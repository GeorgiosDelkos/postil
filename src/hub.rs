//! Multi-repo Agentic Developer Hub: monitored repositories (`hub.json`), background GitHub
//! issue/PR sync, `hippius-mem` recall enrichment, and cached priority/lane triage.

pub(crate) mod blocked;
pub(crate) mod brief;
mod cache;
mod ended;
pub(crate) mod eval;
pub(crate) mod events;
mod follow;
mod links;
mod merging;
mod pipelines;
mod talk;
mod triage;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub(crate) use blocked::{BlockerSource, IssueBlocker};
#[cfg(test)]
use cache::cache_path;
pub(crate) use cache::canonical_or_raw;
use cache::{
    Reread, SyncFetch, carry_sync_state, collect_recall_jobs, keep_own_reviews, load_monitored,
    load_repo_cache, open_with_caches, recall_query, repo_components, resolve_item_memories,
    save_repo_cache,
};
pub(crate) use events::{EventStore, HubEvent, HubEventKind, standing_event, standing_events};
pub(crate) use links::HubLinkedPr;
#[cfg(test)]
pub(crate) use links::closing_issue_numbers;
use links::{
    linked_prs_by_issue, pr_closing_issues, pr_number_of_target, stamp_link, stamp_linked_prs,
};
pub(crate) use pipelines::{
    HubPipelineSummary, HubPipelineWaiting, PipelineBrief, attach_pipelines_with_repos,
    index_best_pipeline_briefs, local_open_pr_for_issue,
};
use triage::re_score_item;
pub(crate) use triage::{decision_label_match, evaluate_issue, evaluate_pr};

use crate::agents::{self, Scanner};
use crate::error::{Error, Result, error_chain};
use crate::files::{Stored, load_versioned, save_json_relaxed};
use crate::github::{self, GhCheck};
use crate::lane::{Lane, WorkKind};
use crate::memory::{HubMemoryHit, HubRecallRequest, Memory};
use crate::repo::Repo;
use crate::run::Notify;
use crate::sync::lock;
use crate::usage::{now_secs, parse_rfc3339_secs};

const HUB_VERSION: u32 = 1;
/// The version of a repository's cache, and the only one read: lists of up to 101 (one past
/// [`github::LIST_LIMIT`], to tell a whole list from a cut one) and where they were cut, checks
/// that settle before they fail, and when the last full fetch started and landed, which other
/// windows read to take it rather than fetch again. A cache of another version is let go, so the
/// first sync after it, as any first sync, makes no events: diffed against one of another shape,
/// items would open anew, and checks would fail or recover anew.
const CACHE_VERSION: u32 = 5;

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
    /// When the full fetch the items are of started: its pull requests' heads are of then or
    /// later ([`RepoSyncState::heads_read_at`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    full_fetch_started_at: Option<u64>,
    /// When that full fetch landed ([`RepoSyncState::last_full_fetch`]), in whichever window
    /// made it: another window takes it rather than fetch again ([`adopt_cache`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    full_fetch_at: Option<u64>,
    /// Where the lists the items are of were cut ([`RepoSyncState::list_cut`]).
    list_cut: events::ListCut,
}

/// One unified Issue or Pull Request analyzed for the Hub priority queue.
#[expect(
    clippy::struct_excessive_bools,
    reason = "HubItem serializes flat GitHub PR/cache boolean flags (`isDraft`, `isFork`, `memoriesChecked`, `createdHere`)"
)]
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
    pub(crate) is_fork: bool,
    #[serde(default)]
    pub(crate) mergeable: Option<String>,
    /// What GitHub last said of whether it merges, once it had worked it out: `mergeable` goes
    /// back to `UNKNOWN` after every push to its base branch, and a conflict told again after
    /// that is no new one ([`events::diff_items`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) known_mergeable: Option<String>,
    /// GitHub's verdict on merging it now (`mergeStateStatus`): `CLEAN`, `BLOCKED` by a branch
    /// rule, `BEHIND` its base, and others.
    #[serde(default)]
    pub(crate) merge_state: Option<String>,
    /// Whether GitHub is to merge it by itself once its branch rules let it.
    #[serde(default)]
    pub(crate) auto_merge: bool,
    /// Whether it is in its base branch's merge queue ([`merging::mark_merging`]).
    #[serde(default)]
    pub(crate) in_merge_queue: bool,
    /// The issues of its repository GitHub itself links this pull request to, by its words or by
    /// hand in its sidebar ([`merging::mark_merging`]): merging it closes them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) github_links: Vec<u64>,
    /// How it is merged where its repository allows no merge commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) merge_method: Option<github::MergeMethod>,
    /// Whether the engineer's approval of it counts on GitHub: someone else opened it, and they
    /// can write to the repository.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) can_approve: bool,
    /// Whether someone asks the engineer by name to review it, until they do. GitHub tells of a
    /// team it asks, but not whether the engineer is in it. `None` until GitHub was read for it:
    /// a request found then may be an old one, and is no news ([`events::diff_items`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) review_asked: Option<bool>,
    /// What was read of the comments on it, and what of them is news to the engineer
    /// ([`talk::mark_talk`]). `None` until a full fetch marked it, and for an issue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) talk: Option<talk::PullTalk>,
    /// GitHub's decision, or, where no review is required and it gives none, what the reviews of
    /// those who can write to the repository come to ([`merging::mark_merging`]).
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
    /// list `gh` gave, so its first listing there is no update ([`events::diff_items`]).
    /// Kept in the cache, for a restart before `gh` lists it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) created_here: bool,
    /// What holds this issue back, as the last full fetch found it ([`blocked::mark_blocked`]):
    /// its `blocked` label, the open issues its body says it is blocked by or depends on, and
    /// those GitHub's issue dependencies say block it. Empty for one that is ready, and for a
    /// pull request.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) blocked_by: Vec<IssueBlocker>,
    /// Active or most recent lane pipeline working on this item (populated dynamically on view).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pipeline: Option<HubPipelineSummary>,
    /// Open PR in the same repository that closes this issue (computed dynamically).
    #[serde(skip_deserializing, default, skip_serializing_if = "Option::is_none")]
    pub(crate) linked_pr: Option<HubLinkedPr>,
    /// Issue numbers in the same repository that this pull request closes (computed dynamically).
    #[serde(skip_deserializing, default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) linked_issues: Vec<u64>,
    /// Latest read-only AI agent evaluation of this item against the live repo.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ai_evaluation: Option<IssueEvaluation>,
    /// What an evaluation of a pull request tells its reviewer, of the commit it names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) brief: Option<brief::PrBrief>,
    /// What the engineer said of this pull request from here, of the commit it names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) own_review: Option<OwnReview>,
    /// True while a background AI evaluation is currently running for this item (never persisted).
    #[serde(
        skip_deserializing,
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(crate) ai_evaluating: bool,
    /// Last failure reason from an AI evaluation attempt for this item (never persisted).
    #[serde(skip_deserializing, default, skip_serializing_if = "Option::is_none")]
    pub(crate) ai_eval_error: Option<String>,
    /// Whether Postil just changed this pull request on GitHub, whose checks are still to be
    /// told: what `checks` says is of before. Never persisted.
    #[serde(
        skip_deserializing,
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub(crate) settling: bool,
    /// For a pull request, the time no later than which GitHub was read for `head_oid`, in
    /// seconds since the epoch: when the last full fetch started. `None` while it is
    /// `settling`, and before a full fetch in this process. Never persisted.
    #[serde(skip_deserializing, default, skip_serializing_if = "Option::is_none")]
    pub(crate) head_as_of: Option<u64>,
}

/// The engineer's own approval of a pull request, or request for changes to it: posted from its
/// page, and from the next read on as GitHub has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct OwnReview {
    /// The commit it is of.
    pub(crate) head_oid: String,
    pub(crate) verdict: crate::github::PrReviewVerdict,
    /// When it was posted, in seconds since the epoch.
    pub(crate) at: u64,
}

impl HubItem {
    /// Whether this is the issue or pull request `number` of its repository.
    fn is(&self, kind: WorkKind, number: u64) -> bool {
        self.kind == kind && self.number == number
    }

    /// Whether this is an issue something holds back ([`Self::blocked_by`]): Up next does not
    /// recommend starting it, and Autopilot leaves it.
    pub(crate) fn is_blocked(&self) -> bool {
        self.kind == WorkKind::Issue && !self.blocked_by.is_empty()
    }

    /// Applies a completed background AI evaluation onto this item's priority, score, and lane,
    /// enforcing deterministic triage safety rails (decision labels, P0/P1 items, and large PRs
    /// are never downgraded to Easy Lane).
    pub(crate) fn apply_ai_evaluation(&mut self, mut eval: IssueEvaluation) {
        eval.priority_score = eval.priority_score.min(100);

        let needs_decision = decision_label_match(&self.labels).is_some();
        let high_priority = matches!(eval.priority, Priority::P0 | Priority::P1);
        let large_pr = self.kind == WorkKind::PullRequest
            && (self.additions.saturating_add(self.deletions) > 300 || self.changed_files > 10);
        if eval.recommended_lane == Lane::Easy && (needs_decision || high_priority || large_pr) {
            eval.recommended_lane = if needs_decision || eval.priority == Priority::P0 {
                Lane::Hard
            } else {
                Lane::Middle
            };
        }

        self.priority = eval.priority;
        self.priority_score = eval.priority_score;
        self.priority_reason.clone_from(&eval.priority_reason);
        self.recommended_lane = eval.recommended_lane;
        self.lane_reason.clone_from(&eval.lane_reason);
        self.ai_evaluation = Some(eval);
    }
}

/// Result of closing a GitHub issue from the Hub (optionally posting an explanatory comment).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CloseIssueOutcome {
    pub(crate) comment_url: Option<String>,
    pub(crate) comment_error: Option<String>,
}

/// What the page showed as checked out when it offered to push it
/// ([`HubManager::publish_repo`]).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct CheckedOut {
    /// Empty when `HEAD` is detached.
    pub(crate) branch: String,
    /// `None` before the first commit.
    pub(crate) head: Option<String>,
}

/// Result of putting a local repository on GitHub ([`HubManager::publish_repo`]).
#[derive(Debug)]
pub(crate) struct PublishOutcome {
    pub(crate) url: Option<String>,
    /// Why its commits are not there, though the repository is.
    pub(crate) push_error: Option<String>,
}

/// Relevance assessment produced by a background read-only AI issue evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum IssueRelevance {
    /// Still valid and actionable against the current codebase.
    Relevant,
    /// Appears already fixed or superseded by recent code changes.
    PossiblyFixed,
    /// Appears obsolete or no longer applicable to the current codebase.
    Irrelevant,
    /// Scope or requirements shifted — needs re-scoping or a human decision.
    NeedsRescoping,
}

/// Cached result of a read-only AI agent evaluating an open Hub item against the repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IssueEvaluation {
    /// Unix timestamp (seconds) when this evaluation completed.
    pub(crate) evaluated_at: u64,
    /// Repository `HEAD` commit OID at evaluation time. A later commit leaves the evaluation as
    /// it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) repo_head: Option<String>,
    /// Item `revision` (`updated_at` for issues, `updated_at:head_oid` for PRs) when evaluated.
    #[serde(default)]
    pub(crate) issue_revision: String,
    /// Agent/model label that produced this evaluation (e.g. `"Claude · haiku"`).
    pub(crate) agent: String,
    /// Whether the issue is still relevant, possibly already fixed, irrelevant, or needs rescoping.
    pub(crate) relevance: IssueRelevance,
    /// Concise summary of current codebase relevance and status.
    pub(crate) summary: String,
    /// Concrete new considerations, related files/commits, or blockers found in the repo.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) considerations: Vec<String>,
    /// Priority rating determined by the agent (`P0`..`P3`).
    pub(crate) priority: Priority,
    /// Numeric priority score (`0..=100`).
    pub(crate) priority_score: u8,
    /// Concise rationale for the priority rating.
    pub(crate) priority_reason: String,
    /// Recommended execution lane (`easy` / `middle` / `hard`).
    pub(crate) recommended_lane: Lane,
    /// Concise rationale for the lane recommendation.
    pub(crate) lane_reason: String,
    /// The older open issue of the same repository this one asks the same of, as the agent
    /// read it and [`eval::valid_duplicate`] let it stand. It names an issue that was open
    /// when the evaluation was kept, which may have closed since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) duplicate_of: Option<u64>,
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
        let state = state.filter(|state| matches!(*state, "passing" | "failing"))?;

        Some(Self {
            state: state.to_owned(),
            head_oid: head_oid.cloned(),
        })
    }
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
    /// The kinds whose list GitHub cut: more are open than those here.
    pub(crate) cut_lists: Vec<WorkKind>,
    /// The pull requests merged from this Postil since it started, by number.
    pub(crate) merged_here: Vec<u64>,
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
    /// Of each repository whose pipelines are not being saved, why
    /// ([`crate::run::Runner::pipelines_not_saved`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) pipelines_not_saved: Vec<String>,
}

/// Whether the Hub can sync `repo`, as far as opening it can tell without asking GitHub: a
/// remote of it is on GitHub ([`is_github_host`]), `origin` (read from a cache) or another,
/// such as the `upstream` of a fork kept on another forge, which `gh` then lists from. With
/// none, `gh` lists nothing and every sync fails, so an opened project is not listed for it
/// ([`HubManager::watch_opened`]); the Repositories sheet still adds any repository by hand.
fn syncs_with_github(repo: &Repo) -> bool {
    repo.origin_host().is_some_and(|host| is_github_host(&host))
        || repo.remote_hosts().iter().any(|host| is_github_host(host))
}

/// Whether `host`, a remote's, is GitHub's: `github.com`, a GitHub Enterprise Cloud tenant
/// (`*.ghe.com`), or any host naming GitHub (an Enterprise Server such as `github.corp.com`,
/// or an SSH alias such as `github-work`). An Enterprise Server under another name is missed,
/// and is added by hand.
fn is_github_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host.contains("github") || host.ends_with(".ghe.com")
}

/// The repository's events check ([`github::check_repo_events_etag`]), sending `etag`. `gh api`
/// goes to github.com unless told a host: taken from the newest item when there is one, else
/// from `repo`'s `origin` remote URL so 0-item repositories still benefit from `ETag` 304 checks.
fn check_events(
    gh: &Path,
    repo: &Repo,
    search_path: &std::ffi::OsStr,
    items: &HashMap<(WorkKind, u64), HubItem>,
    etag: Option<&str>,
) -> Option<github::EtagCheck> {
    // The newest item's, should the items hold two (a repository moved to another host).
    let from_items = items
        .values()
        .filter_map(|item| Some((github::url_host(&item.url)?, &item.created_at)))
        .max_by_key(|(_, created)| *created)
        .map(|(host, _)| host.to_owned());
    let host = from_items.or_else(|| repo.origin_host())?;
    Some(github::check_repo_events_etag(
        gh,
        repo.root(),
        search_path,
        &host,
        etag,
    ))
}

enum EventsAndLists {
    Unchanged,
    RateLimited,
    Fetched {
        etag: Option<String>,
        issues: Result<Vec<github::GhIssue>>,
        prs: Result<Vec<github::GhPr>>,
    },
}

struct EtagQuery<'a> {
    prev_by_key: &'a HashMap<(WorkKind, u64), HubItem>,
    prev_etag: Option<&'a str>,
    shortcut: bool,
}

/// The repository's open issues and its open pull requests, the two lists read at once.
fn fetch_lists(
    gh: &Path,
    repo: &Repo,
    search_path: &std::ffi::OsStr,
) -> (Result<Vec<github::GhIssue>>, Result<Vec<github::GhPr>>) {
    std::thread::scope(|scope| {
        let prs = scope.spawn(|| github::list_prs(gh, repo.root(), search_path));
        let issues = github::list_issues(gh, repo.root(), search_path);
        (
            issues,
            prs.join().expect("gh pr list thread does not panic"),
        )
    })
}

fn fetch_events_and_lists(
    gh: &Path,
    repo: &Repo,
    search_path: &std::ffi::OsStr,
    query: &EtagQuery<'_>,
) -> EventsAndLists {
    let check = || check_events(gh, repo, search_path, query.prev_by_key, query.prev_etag);
    if query.shortcut {
        let etag = match check() {
            Some(github::EtagCheck::Unchanged) => return EventsAndLists::Unchanged,
            Some(github::EtagCheck::RateLimited) => return EventsAndLists::RateLimited,
            Some(github::EtagCheck::Changed(etag)) => etag,
            None => None,
        };
        let (issues, prs) = fetch_lists(gh, repo, search_path);

        return EventsAndLists::Fetched { etag, issues, prs };
    }

    let (check, (issues, prs)) = std::thread::scope(|scope| {
        let check = scope.spawn(check);
        let lists = fetch_lists(gh, repo, search_path);
        let check = check.join().expect("gh events etag thread does not panic");

        (check, lists)
    });
    let etag = match check {
        Some(github::EtagCheck::Changed(etag)) => etag,
        Some(github::EtagCheck::Unchanged | github::EtagCheck::RateLimited) => {
            query.prev_etag.map(str::to_owned)
        }
        None => None,
    };

    EventsAndLists::Fetched { etag, issues, prs }
}

/// Callback invoked outside internal locks whenever a sync produces new [`HubEvent`]s.
pub(crate) type EventCallback = Arc<dyn Fn(&[HubEvent], &[HubItem]) + Send + Sync>;

/// Callback invoked outside internal locks with a repository's path, its items and when the
/// read of GitHub they came from started (seconds since the epoch; an adopted cache's start),
/// each time a full fetch of it lands, whether or not it raised events.
pub(crate) type ItemsCallback = Arc<dyn Fn(&str, &[HubItem], u64) + Send + Sync>;

/// Callback invoked outside internal locks with an issue as it is once an AI evaluation of it
/// was applied: its lane and priority may have changed with no event to say so.
pub(crate) type EvaluatedCallback = Arc<dyn Fn(&HubItem) + Send + Sync>;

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

/// The sync interval before the scheduler has said one ([`SyncPace`]): the settings' default.
const DEFAULT_SYNC_INTERVAL_SECS: u64 = 600;

/// The longest a repository goes without a full issue and pull request fetch, whatever the
/// events `ETag` says: GitHub's events feed carries no check run or status events and can lag.
const FULL_REFRESH_SECS: u64 = 15 * 60;

/// How the scheduler syncs, from the settings it reads each time it wakes: a change to them
/// holds from its next wake, which saving them asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SyncPace {
    /// How long a repository goes between syncs (`autopilot.syncIntervalSecs`).
    pub(crate) interval_secs: u64,
    /// Autopilot is on: each sync at the interval reads the lists in full, as GitHub's events
    /// feed can say nothing of a push for minutes, and Autopilot acts on what the Hub sees.
    pub(crate) autopilot: bool,
}

/// The shortest a repository goes between full fetches while Autopilot is on, whatever the
/// interval: one costs about 6 of GitHub's 5,000 GraphQL points an hour, so a minute is some
/// 360 an hour for each repository, where the 30-second interval allowed would be twice that.
/// Syncs between full fetches may still take the events shortcut.
const MIN_FULL_REFRESH_SECS: u64 = 60;

impl SyncPace {
    /// The pace the Autopilot settings give.
    pub(crate) fn of(autopilot: &crate::settings::AutopilotSettings) -> Self {
        Self {
            interval_secs: autopilot.sync_interval_secs,
            autopilot: autopilot.enabled,
        }
    }

    /// The longest a repository goes without a full fetch: the interval while Autopilot is on
    /// (no shorter than [`MIN_FULL_REFRESH_SECS`] and no longer than [`FULL_REFRESH_SECS`]),
    /// and [`FULL_REFRESH_SECS`] while it is off.
    fn full_refresh_secs(self) -> u64 {
        if self.autopilot {
            self.interval_secs
                .clamp(MIN_FULL_REFRESH_SECS, FULL_REFRESH_SECS)
        } else {
            FULL_REFRESH_SECS
        }
    }
}

/// How long an issue created here is kept in the list though a full fetch leaves it out:
/// a sync already under way fetched before it existed, and GitHub's list can lag behind its
/// creation. Past it, an issue a fetch leaves out is taken as gone (closed since, say).
const CREATED_GRACE_SECS: u64 = 5 * 60;

/// The most items one sync recalls team memories for.
const MAX_SYNC_RECALLS: usize = 15;

/// The most pull requests closed here kept to ask for the last words on, while GitHub cannot be
/// asked.
const MAX_ENDED_HERE: usize = 20;

/// Why nothing that asks GitHub works without its CLI.
const GH_MISSING: &str = "GitHub CLI (`gh`) is not installed on PATH";

/// GitHub's hard maximum length for an issue comment body (in Unicode scalar values).
const MAX_GITHUB_COMMENT_CHARS: usize = 65_536;

/// The full fetch in `repo`'s cache, another window's, when it is to be taken rather than
/// fetch again: it landed less than `full_refresh_secs` ago, and started after `held`, when
/// the last full fetch this window holds started. By its start, not its landing: two fetches
/// that overlapped (a window that waited out [`cache::FETCH_WAIT`]) may land in either order,
/// and the one that started first may have read GitHub before a push the other saw.
fn adopt_cache(repo: &Repo, held: Option<u64>, full_refresh_secs: u64) -> Option<SyncFetch> {
    let cache = load_repo_cache(repo)?;
    let landed = cache.full_fetch_at?;
    let started = cache.full_fetch_started_at?;
    let now = now_secs();
    let fresh = landed <= now && now - landed < full_refresh_secs;
    let newer = held.is_none_or(|held| started > held);

    (fresh && newer).then_some(SyncFetch::Updated {
        items: cache.items,
        cut: cache.list_cut,
        etag: cache.events_etag,
        ended: ended::Ends::default(),
        adopted: Some((started, landed)),
    })
}

/// Whether a change made here `at` is less than [`CREATED_GRACE_SECS`] old at `now`. A time
/// ahead of `now` is a clock set back since: how long has passed is unknown, so the grace is
/// over rather than lasting until the clock catches up.
fn in_grace(at: u64, now: u64) -> bool {
    now.checked_sub(at)
        .is_some_and(|passed| passed < CREATED_GRACE_SECS)
}

/// Strips from `items`, a full fetch, issues or PRs closed/merged here less than
/// [`CREATED_GRACE_SECS`] ago so an in-flight sync that ran before the close/merge cannot
/// resurrect them or raise a spurious opened event. Entries are dropped once a full fetch omits
/// them or the grace expires.
fn prune_closed(pending: &mut Vec<(WorkKind, u64, u64)>, items: &mut Vec<HubItem>, now: u64) {
    pending.retain(|&(kind, number, at)| {
        let listed = items.iter().any(|item| item.is(kind, number));
        if !listed || !in_grace(at, now) {
            return false;
        }

        items.retain(|item| !item.is(kind, number));

        true
    });
}

/// Merges into `items`, a full fetch, the issues created here that it leaves out, and keeps in
/// `pending` those still owed a fetch of their own: not listed yet, and created less than
/// [`CREATED_GRACE_SECS`] before `now`.
fn merge_created(pending: &mut Vec<(HubItem, u64)>, items: &mut Vec<HubItem>, now: u64) {
    pending.retain(|(created, at)| {
        let listed = items
            .iter()
            .any(|item| item.is(created.kind, created.number));
        if listed || !in_grace(*at, now) {
            return false;
        }

        items.push(created.clone());

        true
    });
}

/// Draws ready in `items`, a full fetch, the pull requests marked ready here less than
/// [`CREATED_GRACE_SECS`] ago that it still lists as drafts: a sync under way read GitHub
/// before the change, and GitHub's list can lag behind it. Drawn a draft and then ready by the
/// next fetch, the pull request would raise a second [`HubEventKind::PrReadyForReview`] after
/// the one raised as it was marked ([`HubManager::mark_ready`]). An entry is let go once a
/// fetch lists the pull request ready or leaves it out, or the grace is over: from then on a
/// fetch says what GitHub holds, a draft again included.
fn keep_ready(pending: &mut Vec<(u64, u64)>, items: &mut [HubItem], now: u64) {
    pending.retain(|&(number, at)| {
        let Some(item) = items
            .iter_mut()
            .find(|item| item.is(WorkKind::PullRequest, number) && item.is_draft)
        else {
            return false;
        };

        if !in_grace(at, now) {
            return false;
        }

        item.is_draft = false;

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
    /// Where the lists `items` are of were cut, as GitHub gave them: an item closed here since
    /// leaves `items`, and a cut list stays cut.
    list_cut: events::ListCut,
    /// Issues created here, with when: merged into what a full fetch returns until it lists
    /// them itself, or [`CREATED_GRACE_SECS`] passes ([`merge_created`]).
    pending_created: Vec<(HubItem, u64)>,
    /// Issues or PRs closed/merged here, with when: stripped from an in-flight full fetch until
    /// GitHub omits them or [`CREATED_GRACE_SECS`] passes ([`prune_closed`]).
    pending_closed: Vec<(WorkKind, u64, u64)>,
    /// The pull requests closed or merged here whose last comments no fetch asked for yet, as
    /// they were, the last closed last ([`ended::settle_gone`]).
    ended_here: Vec<HubItem>,
    /// Pull requests marked ready here, by number, with when: drawn ready in a full fetch that
    /// still lists them as drafts, until one lists them ready or [`CREATED_GRACE_SECS`]
    /// passes ([`keep_ready`]).
    marked_ready: Vec<(u64, u64)>,
    /// Pull requests the engineer reviewed from here, by number, with when: a fetch that began no
    /// later still lists them as asked ([`cache::end_requests`]).
    reviewed_here: Vec<(u64, u64)>,
    /// Pull requests merged from Postil in this process, by number: the page says so of the
    /// ones it asked for.
    merged_here: Vec<u64>,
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
    /// When that fetch started: GitHub's heads of the pull requests are of then or later
    /// ([`HubItem::head_as_of`]). An unchanged events feed moves it on not: a push may reach
    /// the feed late.
    heads_read_at: Option<u64>,
    /// The next sync fetches in full, not trusting an unchanged events feed: a change Postil
    /// made itself (Mark ready) is not in the feed, and a Sync all that found this repository
    /// already syncing asked for one. Taken when a fetch starts, and set again by a sync that
    /// fails, whose fetch never landed.
    full_fetch_wanted: bool,
    /// A sync was asked for while one was under way: another follows it, unless that one's fetch
    /// took `full_fetch_wanted` after it was asked.
    asked_again: bool,
    /// The pull requests Postil changed lately, whose checks are waited for ([`follow`]).
    followed: Vec<follow::Followed>,
    /// The fetch under way took `full_fetch_wanted`: a sync that fails owes it still.
    full_fetch_taken: bool,
    /// The repository was not selected at some point since its snapshot was taken: what
    /// changed meanwhile is not news, so its next sync while selected raises no events.
    unwatched: bool,
    /// A sync waited out the whole of [`HubManager::fetch_wait`] for another window's lock
    /// on this repository's fetch: that window is taken as stuck, and later syncs only try the
    /// lock, rather than wait as long again, until they find it free.
    fetch_lock_stuck: bool,
    /// A sync of the repository landed in this process: its snapshot is GitHub's as of then,
    /// not a cache from before this window started.
    landed_here: bool,
}

/// What [`save_repo_cache`] writes: when the repository was synced, its items, and its
/// [`SyncMarks`] ([`RepoSyncState::cache_snapshot`]).
type CacheSnapshot = (u64, Vec<HubItem>, SyncMarks);

/// What a repository's cache holds of how its items were read, beside them: the events `ETag`,
/// when the last full fetch started and landed, and where its lists were cut.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SyncMarks {
    events_etag: Option<String>,
    /// When the full fetch started and when it landed.
    full_fetch: Option<(u64, u64)>,
    list_cut: events::ListCut,
}

impl RepoSyncState {
    /// The state of a repository whose snapshot is `cache`, read from its disk: shown, and
    /// `trusted` (taken since the repository was listed) or not, as [`Self::has_synced_once`]
    /// says.
    fn from_cache(cache: RepoCacheFile, trusted: bool) -> Self {
        Self {
            items: cache.items,
            list_cut: cache.list_cut,
            last_synced: Some(cache.synced_at),
            has_synced_once: trusted,
            events_etag: cache.events_etag,
            ..Self::default()
        }
    }

    /// What the repository's cache is to hold, taken under the lock and written outside it.
    /// `None` for a repository never synced, which writes no cache: a restart would read it
    /// as a whole snapshot (`has_synced_once`).
    fn cache_snapshot(&self) -> Option<CacheSnapshot> {
        self.last_synced
            .map(|ts| (ts, self.items.clone(), self.sync_marks()))
    }

    /// The events `ETag`, the last full fetch this state holds, and where its lists were cut, as
    /// its cache keeps them.
    fn sync_marks(&self) -> SyncMarks {
        SyncMarks {
            events_etag: self.events_etag.clone(),
            full_fetch: self
                .last_full_fetch
                .map(|landed| (self.heads_read_at.unwrap_or(landed), landed)),
            list_cut: self.list_cut.clone(),
        }
    }

    /// Its pull requests, to find the one that closes an issue outside the lock
    /// ([`stamp_link`]).
    fn prs(&self) -> Vec<HubItem> {
        self.items
            .iter()
            .filter(|item| item.kind == WorkKind::PullRequest)
            .cloned()
            .collect()
    }

    /// What [`stamp_link`] needs to stamp an item of `kind`: the pull requests, for an issue.
    fn prs_to_link(&self, kind: WorkKind) -> Vec<HubItem> {
        if kind == WorkKind::Issue {
            self.prs()
        } else {
            Vec::new()
        }
    }

    /// The next sync fetches in full, for a change made here that the events feed may not
    /// tell, and trusts no `ETag` read while the change was in flight.
    fn want_full_fetch(&mut self) {
        self.events_etag = None;
        self.full_fetch_wanted = true;
    }

    /// Adds `item`, just created here, in place of any it holds under the same number, and
    /// keeps it through the full fetches that do not list it yet ([`merge_created`]).
    fn record_created(&mut self, mut item: HubItem) {
        let (kind, number) = (item.kind, item.number);
        item.created_here = true;

        self.items.retain(|held| !held.is(kind, number));
        self.items.push(item.clone());
        self.pending_closed
            .retain(|&(k, n, _)| (k, n) != (kind, number));
        self.pending_created
            .retain(|(created, _)| !created.is(kind, number));
        self.pending_created.push((item, now_secs()));
    }

    /// A copy of its items, each by its kind and number.
    fn items_by_key(&self) -> HashMap<(WorkKind, u64), HubItem> {
        self.items
            .iter()
            .map(|item| ((item.kind, item.number), item.clone()))
            .collect()
    }

    /// Lets go of those `ended` tells the last words on, and has the next fetch ask for those it
    /// lacks; with `is_news` false, nothing is owed, as nothing the fetch found is told.
    fn settle_ended(&mut self, ended: &ended::Ends, is_news: bool) {
        if !is_news {
            self.ended_here.clear();

            return;
        }

        self.ended_here.retain(|item| !ended.tells_of(item.number));
        self.await_last_words(ended.owed(&self.ended_here));
    }

    /// Has the next fetch ask for the last words on `ended`, pull requests in no list any more.
    fn await_last_words(&mut self, ended: Vec<HubItem>) {
        self.ended_here.extend(ended);
        let over = self.ended_here.len().saturating_sub(MAX_ENDED_HERE);
        self.ended_here.drain(..over);
    }

    /// Drops item `number`, just closed or merged here, and keeps it out of the full fetches
    /// that still list it ([`prune_closed`]).
    fn record_closed(&mut self, kind: WorkKind, number: u64) {
        let gone = self
            .items
            .extract_if(.., |held| held.is(kind, number))
            .collect();
        if kind == WorkKind::PullRequest {
            self.await_last_words(gone);
        }
        self.pending_created
            .retain(|(created, _)| !created.is(kind, number));
        self.pending_closed
            .retain(|&(k, n, _)| (k, n) != (kind, number));
        self.pending_closed.push((kind, number, now_secs()));
    }

    /// The issues that pull request `number` closes: by its own words, and by the issues'
    /// stamps.
    fn issues_closed_by(&self, number: u64) -> Vec<u64> {
        let mut issues = Vec::new();
        for item in &self.items {
            if item.is(WorkKind::PullRequest, number) {
                issues.extend(&item.linked_issues);
                issues.extend(pr_closing_issues(item));
            } else if item.kind == WorkKind::Issue
                && item
                    .linked_pr
                    .as_ref()
                    .is_some_and(|pr| pr.number == number)
            {
                issues.push(item.number);
            }
        }

        issues
    }

    /// Whether a sync is due at `now`: not in flight, past any backoff, and older than
    /// `interval_secs`. A timestamp in the future (the clock went back) counts as due rather
    /// than stalling syncs until the clock catches up.
    fn is_due(&self, now: u64, interval_secs: u64) -> bool {
        !self.syncing
            && !self.in_backoff(now)
            && self
                .last_synced
                .is_none_or(|ts| ts > now || now - ts >= self.interval(now, interval_secs))
    }

    /// Whether a failed sync's backoff still holds at `now`. A retry time further ahead than
    /// the longest backoff means the clock went back, and the backoff is over.
    fn in_backoff(&self, now: u64) -> bool {
        self.next_retry_at > now && self.next_retry_at - now <= MAX_BACKOFF_SECS
    }

    /// When what is held was read, of a repository that is `selected` or not, or `None` when the
    /// next full fetch raises no events: what changed since is no news then.
    fn known_at(&self, selected: bool) -> Option<u64> {
        (selected && !self.unwatched && self.has_synced_once)
            .then(|| self.heads_read_at.or(self.last_synced))
            .flatten()
    }

    /// A sync landed at `ts`: synced then, with no error and no backoff.
    fn landed(&mut self, ts: u64) {
        self.landed_here = true;
        self.last_synced = Some(ts);
        self.error = None;
        self.consecutive_errors = 0;
        self.next_retry_at = 0;
    }

    /// A sync failed with `error`: shown, and the next try waits 2, 4, 8, then 15 minutes.
    fn failed(&mut self, error: String) {
        self.error = Some(error);
        self.consecutive_errors = self.consecutive_errors.saturating_add(1);
        let shift = self.consecutive_errors.saturating_sub(1).min(3);
        let backoff_secs = (120u64 << shift).min(MAX_BACKOFF_SECS);
        self.next_retry_at = now_secs().saturating_add(backoff_secs);
    }

    /// Whether the events `ETag` may stand in for a full fetch: a full fetch landed less than
    /// `full_refresh_secs` before `now` ([`SyncPace::full_refresh_secs`]), and no pull request
    /// waits on something the events feed does not report (checks still running, mergeability
    /// GitHub has not computed yet). A draft marked ready is not reported either, and is left
    /// to the next full fetch: drafts can stay drafts for weeks, and holding the shortcut off
    /// for them would hold it off for good. So, for the same reason, are checks that wait only
    /// on a deployment's approval, and checks still pending on a pull request untouched for
    /// [`STALE_PENDING_SECS`] (a run queued for a runner that is offline): the full fetch sees
    /// them end within `full_refresh_secs`.
    fn etag_shortcut_allowed(&self, now: u64, full_refresh_secs: u64) -> bool {
        let fresh = self
            .last_full_fetch
            .is_some_and(|ts| ts <= now && now - ts < full_refresh_secs);
        fresh
            && !self.is_following(now)
            && !self.items.iter().any(|item| {
                item.kind == WorkKind::PullRequest
                    && ((item.checks_state.as_deref() == Some("pending")
                        && !awaits_only_approval(item)
                        && !untouched_for(item, STALE_PENDING_SECS, now))
                        || item.mergeable.as_deref() == Some("UNKNOWN")
                        || (item.merge_state.as_deref() == Some("UNKNOWN")
                            && !untouched_for(item, STALE_PENDING_SECS, now)))
            })
    }
}

/// The name of the folder at `path`, or the whole of a path that ends in none.
fn folder_name(path: &str) -> String {
    Path::new(path).file_name().map_or_else(
        || path.to_owned(),
        |name| name.to_string_lossy().into_owned(),
    )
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
    parse_rfc3339_secs(&item.updated_at)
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
    /// Cached opened [`Repo`] handles keyed by monitored path so repeated `/api/hub` calls
    /// do not re-spawn `git rev-parse` and `git remote get-url origin`.
    repo_cache: HashMap<String, Arc<Repo>>,
    sync_generation: u64,
    newer_file: bool,
    /// `hub.json` as this process last read or wrote it: another Postil writes it too.
    seen: Option<crate::repo::FileStamp>,
    events: EventStore,
    event_seq: u64,
    /// The id of the entry of each request a run waits for the engineer's answer to, by its
    /// repository path, run id and number, until the request closes
    /// ([`HubManager::raise_for_engineer`]). Only in memory: a run's requests close with
    /// this process.
    waits: HashMap<(String, String, usize), String>,
    /// How the scheduler last said to sync ([`HubManager::sync_due`]); `None` until it has,
    /// when Autopilot is taken as off.
    pace: Option<SyncPace>,
}

impl Inner {
    /// The longest a repository goes without a full fetch, at the pace last set.
    fn full_refresh_secs(&self) -> u64 {
        self.pace
            .map_or(FULL_REFRESH_SECS, SyncPace::full_refresh_secs)
    }

    /// Whether a sync of `path` may start: it is monitored still (it may have been removed
    /// since it was picked) and none is under way.
    fn syncable(&self, path: &str) -> bool {
        self.repos.iter().any(|r| r.path == path)
            && !self.by_path.get(path).is_some_and(|e| e.syncing)
    }

    /// The selected repositories whose folder is there: those the scheduler syncs.
    fn watchable(&self) -> impl Iterator<Item = &MonitoredRepo> {
        self.repos
            .iter()
            .filter(|repo| repo.selected && Path::new(&repo.path).is_dir())
    }

    /// The path the repository at `repo_path` is listed under, if it is: its `canonical` one
    /// or the one given.
    fn listed_path(&self, canonical: &str, repo_path: &str) -> Option<&str> {
        self.repos
            .iter()
            .map(|repo| repo.path.as_str())
            .find(|path| *path == canonical || *path == repo_path)
    }

    /// The state of `path` while its sync is still sync `generation`; `None` once the
    /// repository was removed, or synced anew.
    fn state_of_sync(&mut self, path: &str, generation: u64) -> Option<&mut RepoSyncState> {
        self.by_path
            .get_mut(path)
            .filter(|state| state.generation == generation)
    }

    /// The items of each selected repository.
    fn items_of_selected(&self) -> Vec<Vec<HubItem>> {
        self.repos
            .iter()
            .filter(|repo| repo.selected)
            .filter_map(|repo| self.by_path.get(&repo.path))
            .map(|state| state.items.clone())
            .collect()
    }

    /// The key the state of the repository at `repo_path` is kept under, if one is: its
    /// `canonical` path first, so a path written another way still reaches it.
    fn state_key<'a>(&self, canonical: &'a str, repo_path: &'a str) -> Option<&'a str> {
        [canonical, repo_path]
            .into_iter()
            .find(|key| self.by_path.contains_key(*key))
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
    on_items: Arc<Mutex<Option<ItemsCallback>>>,
    on_evaluated: Arc<Mutex<Option<EvaluatedCallback>>>,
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
    /// Serializes in-process `hub-events.json` snapshots and writes so a concurrent `remove_repo`
    /// cannot be overwritten by an older snapshot taken before the removal.
    events_writes: Arc<Mutex<()>>,
    /// How long a sync waits for another window's sync of the same repository
    /// ([`cache::hold_fetch`]): [`cache::FETCH_WAIT`], shorter in tests.
    fetch_wait: Duration,
    /// What queries found of the issues that issues' bodies name, for every repository's
    /// sync, kept for the sync interval ([`blocked::BlockerCache`]).
    blockers: Arc<Mutex<blocked::BlockerCache>>,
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

/// What a sync that ended leaves to write and to tell once the Hub's state is let go: nothing
/// more than telling the pages for one that found nothing new or failed.
#[derive(Default)]
struct Synced {
    /// The items of a full fetch, and the events their changes raised.
    items: Vec<HubItem>,
    events: Vec<HubEvent>,
    /// When the read of GitHub the items came from started ([`ItemsCallback`]).
    read_at: u64,
    /// When the sync landed and its marks, for the cache; `None` for another window's fetch,
    /// which the cache holds already.
    to_cache: Option<(u64, SyncMarks)>,
    events_to_save: Option<Vec<HubEvent>>,
}

/// Writes `snapshot` to `repo`'s cache.
fn save_snapshot(repo: &Repo, (synced_at, items, marks): &CacheSnapshot) {
    save_repo_cache(repo, *synced_at, items, marks.clone());
}

/// Where [`HubManager::create_issue`] left the issue it made.
enum Kept {
    /// Kept with its repository's items; and the repository's cache to write, if it was synced.
    Listed(Option<CacheSnapshot>),
    /// The repository is no longer listed: kept nowhere.
    Unlisted,
    /// The repository must be selected, and the file's lock was not held: try again with it.
    LockFirst,
}

impl HubManager {
    /// Creates a new Hub manager backed by `<config dir>/hub.json` when `file` is `Some`,
    /// which tells the page of its every change through `notify`
    /// ([`crate::run::Signals::hub`]).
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
        for (path, repo, cached) in open_with_caches(&repos) {
            repo_cache.insert(path.clone(), repo);
            if let Some(cached) = cached {
                // A snapshot taken before the repository was last added (removed, maybe long
                // ago) is shown, but its first sync is a first, and raises no events for all
                // that changed since (`hydrate`).
                let listed = repos.iter().find(|r| r.path == path);
                let trusted = cached.synced_at >= listed.map_or(0, |r| r.added_at);
                let mut state = RepoSyncState::from_cache(cached, trusted);
                // Not selected, its snapshot is not watched.
                state.unwatched = listed.is_some_and(|r| !r.selected);
                by_path.insert(path, state);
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
                waits: HashMap::new(),
                pace: None,
            })),
            on_events: Arc::new(Mutex::new(None)),
            on_items: Arc::new(Mutex::new(None)),
            on_evaluated: Arc::new(Mutex::new(None)),
            scheduler: Arc::new(SchedulerControl::default()),
            sync_slots: Arc::new(SyncSlots::default()),
            cache_writes: Arc::new(Mutex::new(())),
            events_writes: Arc::new(Mutex::new(())),
            fetch_wait: cache::FETCH_WAIT,
            blockers: Arc::new(Mutex::new(blocked::BlockerCache::default())),
        }
    }

    /// Registers a listener invoked outside internal locks whenever a sync emits new events.
    pub(crate) fn set_event_listener(&self, listener: EventCallback) {
        *lock(&self.on_events) = Some(listener);
    }

    /// Registers a listener invoked outside internal locks with each issue an AI evaluation was
    /// applied to, as the snapshot then holds it.
    pub(crate) fn set_evaluated_listener(&self, listener: EvaluatedCallback) {
        *lock(&self.on_evaluated) = Some(listener);
    }

    /// Registers a listener invoked outside internal locks with what each full fetch read,
    /// before the pages are told the sync ended: what it changes from those items is there
    /// when they read the Hub again.
    pub(crate) fn set_items_listener(&self, listener: ItemsCallback) {
        *lock(&self.on_items) = Some(listener);
    }

    /// Starts the backend background sync scheduler (idempotent).
    /// Sleeps until the exact next due repo deadline (instead of polling every 15s) and invokes
    /// `on_tick` on each wake so deferred Autopilot items can drain as slots or quota free up.
    /// While `on_tick` returns true (work still waits), the sleep is at most
    /// [`PENDING_RETRY`], so a freed slot is used within that rather than a whole interval.
    pub(crate) fn start_scheduler(
        &self,
        pace_fn: Arc<dyn Fn() -> SyncPace + Send + Sync>,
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

                    // One that panicked is tried again after the shortest interval.
                    wait = crate::panics::catch(|| {
                        let asked = pace_fn();
                        let pace = SyncPace {
                            interval_secs: asked.interval_secs.clamp(30, 3600),
                            ..asked
                        };
                        manager.sync_due(pace, use_memory_fn());

                        let pending = on_tick();
                        let due = manager.next_due_wait(pace.interval_secs);

                        if pending { due.min(PENDING_RETRY) } else { due }
                    })
                    .unwrap_or(Duration::from_secs(30));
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
        for repo in inner.watchable() {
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
                    .map_or(now, |ts| ts.saturating_add(s.interval(now, interval_secs))),
                None => now,
            };
            let remaining = due_at.saturating_sub(now);
            min_wait = min_wait.min(remaining.max(1));
        }

        Duration::from_secs(min_wait)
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
        self.wake_scheduler();
    }

    /// Returns the current unread Hub event count without cloning items or inspecting repos.
    pub(crate) fn unread_events(&self) -> usize {
        lock(&self.inner).events.unread_count()
    }

    /// Returns the total open issues and pull requests across currently selected monitored repos
    /// from the in-memory snapshot (no repo opens or filesystem I/O, keeping `/api/hub/badge`
    /// fast).
    pub(crate) fn open_item_count(&self) -> usize {
        let inner = lock(&self.inner);
        inner
            .repos
            .iter()
            .filter(|entry| entry.selected)
            .filter_map(|entry| inner.by_path.get(&entry.path))
            .map(|state| state.items.len())
            .sum()
    }

    /// Marks one event (`Some(id)`) or all events (`None`) as read and persists the event store.
    pub(crate) fn mark_events_read(&self, id: Option<&str>) {
        let writing_events = lock(&self.events_writes);
        let (changed, to_save) = {
            let mut inner = lock(&self.inner);
            let changed = inner.events.mark_read(id);
            let to_save = changed.then(|| inner.events.snapshot()).flatten();
            (changed, to_save)
        };
        self.save_events(to_save, &[]);

        drop(writing_events);
        if changed {
            (self.notify)();
        }
    }

    /// Writes `snapshot`, if there is one, to the events file, with nothing kept there of the
    /// `removed` repositories. For a caller that holds [`Self::events_writes`].
    fn save_events(&self, snapshot: Option<Vec<HubEvent>>, removed: &[String]) {
        if let Some(snapshot) = snapshot
            && let Some(file) = &self.events_file
        {
            events::save_events_file(file, snapshot, removed);
        }
    }

    /// Writes `snapshot`, if there is one, to the cache of the repository listed as `path`,
    /// through the handle kept for it: opening one runs `git`, which every other repository's
    /// cache write would wait for. For a caller that holds [`Self::cache_writes`] since it
    /// took the snapshot.
    fn save_cache(&self, path: &str, snapshot: Option<&CacheSnapshot>) {
        if let Some(snapshot) = snapshot
            && let Some(repo) = self.cached_repo(path)
        {
            save_snapshot(&repo, snapshot);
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
            |i| i.is(WorkKind::PullRequest, number) && i.head_oid.as_deref() == Some(head_oid),
            |slot| slot.ci_failure_excerpt = Some(excerpt),
        );
    }

    /// Draws the pull request of `repo_path` that `target` names (its URL or number) ready,
    /// once GitHub took the change (`POST api/pr/ready`): a sync whose events check finds nothing
    /// new keeps the items it holds, and would keep showing a draft, with Mark ready, until the
    /// next full fetch. A fetch that read GitHub before the change does not draw it a draft
    /// again ([`keep_ready`]); a later one says what GitHub holds, a draft again included.
    ///
    /// The snapshot now says ready, so no sync will find the change: the event a sync would
    /// have made of it is raised here, once ([`Self::raise_here`]), only when the snapshot
    /// held a draft to draw ready.
    pub(crate) fn mark_ready(&self, repo_path: &str, target: &str) {
        let number = pr_number_of_target(target);

        // A full fetch under way read the draft before GitHub took the change, and its items
        // would replace these: the next sync reads GitHub again rather than trust the events feed,
        // which does not list the change. And marked ready, its checks may start only now.
        self.follow(repo_path, target, None);

        let mut marked = None;
        self.change_item(
            repo_path,
            |i| {
                i.kind == WorkKind::PullRequest
                    && i.is_draft
                    && (i.url == target || Some(i.number) == number)
            },
            |slot| {
                slot.is_draft = false;
                if slot.ai_evaluation.is_none() {
                    let memories = slot.memories.clone();
                    let components = slot.affected_components.clone();
                    *slot = triage::re_score_item(slot.clone(), memories, &components);
                }
                marked = Some(slot.number);
            },
        );

        let Some(marked) = marked else {
            return;
        };

        let canonical = canonical_or_raw(repo_path);
        {
            let mut inner = lock(&self.inner);
            let key = inner.state_key(&canonical, repo_path);
            if let Some(state) = key.and_then(|key| inner.by_path.get_mut(key)) {
                state.marked_ready.retain(|&(number, _)| number != marked);
                state.marked_ready.push((marked, now_secs()));
            }
        }
        self.raise_here(repo_path, marked, HubEventKind::PrReadyForReview);
    }

    /// Raises `event_kind` for pull request `number` of `repo_path` as the snapshot holds it,
    /// for a change Postil made on GitHub itself and drew in the snapshot at once: no sync
    /// will find a difference to make the event of. It joins the events feed already read, as
    /// the engineer made the change and is not to be told of it (nor is a desktop
    /// notification sent for a read event), and goes to the listener as a sync's events do,
    /// on a thread of its own: the caller is answering a request, and the listener may launch
    /// a pipeline. Nothing is raised for a repository that is not selected or was never
    /// synced, as a sync raises none for it either.
    fn raise_here(&self, repo_path: &str, number: u64, event_kind: HubEventKind) {
        let Some((event, items)) =
            self.add_event(repo_path, (WorkKind::PullRequest, number), event_kind, None)
        else {
            return;
        };
        let Some(listener) = lock(&self.on_events).clone() else {
            return;
        };
        drop(
            std::thread::Builder::new()
                .name("hub-raise".to_owned())
                .spawn(move || listener(&[event], &items)),
        );
    }

    /// Raises `event_kind`, said as `summary`, for the issue or pull request of `request`'s
    /// pipeline in `repo_path`: its run waits for the engineer's answer to it, or was stopped
    /// as nobody answered it. Unread, it counts in the Activity bell, until the request
    /// closes for one that waits ([`Self::close_request`]); it goes to no listener, as it is
    /// no change on GitHub for Autopilot to act on. Returns it, for the caller's desktop
    /// notification, or `None` for a run of no pipeline's item, or when the Hub does not show
    /// the item (as [`Self::raise_here`]).
    pub(crate) fn raise_for_engineer(
        &self,
        repo_path: &str,
        request: &crate::run::RunRequest,
        event_kind: HubEventKind,
        summary: String,
    ) -> Option<HubEvent> {
        let item = request.item?;
        let (event, _) = self.add_event(repo_path, item, event_kind, Some(summary))?;
        if event_kind == HubEventKind::AgentWaits {
            let key = (
                repo_path.to_owned(),
                request.run_id.clone(),
                request.request.number,
            );
            lock(&self.inner).waits.insert(key, event.id.clone());
        }

        Some(event)
    }

    /// Tells the engineer, in the Activity bell and by a desktop notification at `level`, that
    /// Autopilot stopped `pipeline` of the repository at `repo_root` to ask them, as `summary`
    /// says; by the notification alone when the Hub does not show its item. It goes to no
    /// listener, as [`Self::raise_for_engineer`], and is read once [`Self::close_autopilot_asks`].
    pub(crate) fn raise_autopilot_asks(
        &self,
        repo_root: &Path,
        pipeline: &crate::run::pipeline::PipelineRun,
        summary: &str,
        level: crate::settings::NotificationLevel,
    ) {
        let root = repo_root.to_string_lossy();
        let item = (pipeline.kind, pipeline.number);
        let kind = HubEventKind::AgentWaits;
        if let Some((event, _)) = self.add_event(&root, item, kind, Some(summary.to_owned())) {
            crate::autopilot::notify_events(&[event], level);
        } else {
            let name = repo_root.file_name().unwrap_or(repo_root.as_os_str());
            let name = name.to_string_lossy();
            crate::autopilot::notify_request(&name, &pipeline.id, summary, level);
        }
    }

    /// The engineer dealt with what Autopilot asked them of `item` of `repo_path`: the entry that
    /// said so ([`Self::raise_autopilot_asks`]) is marked read.
    pub(crate) fn close_autopilot_asks(&self, repo_path: &str, item: (WorkKind, u64)) {
        self.read_waits(repo_path, item, crate::autopilot::tells_autopilot_asks);
    }

    /// Tells the engineer that Postil merged pull request `number` of `repo_path` though someone
    /// had just closed it on GitHub. Unread, it counts in the Activity bell; it goes to no
    /// listener, as [`Self::raise_for_engineer`].
    pub(crate) fn raise_merged_closed(&self, repo_path: &Path, number: u64) {
        let summary = "Merged by Postil just after it was closed on GitHub: revert it there if it \
                       was not to be merged";
        drop(self.add_event(
            &repo_path.to_string_lossy(),
            (WorkKind::PullRequest, number),
            HubEventKind::PrClosedOrMerged,
            Some(summary.to_owned()),
        ));
    }

    /// Request `number` of run `run_id` of `repo_path` was answered, withdrawn or stopped: the
    /// entry that said it waits ([`Self::raise_for_engineer`]) is marked read, and stays in
    /// the feed. Returns whether such an entry was known.
    pub(crate) fn close_request(&self, repo_path: &str, run_id: &str, number: usize) -> bool {
        let key = (repo_path.to_owned(), run_id.to_owned(), number);
        let raised = lock(&self.inner).waits.remove(&key);
        if let Some(id) = &raised {
            self.mark_events_read(Some(id));
        }

        raised.is_some()
    }

    /// Forgets which entry said each request waits, as a restart does.
    #[cfg(test)]
    pub(crate) fn forget_waits(&self) {
        lock(&self.inner).waits.clear();
    }

    /// The pipeline of `item` of `repo_path` waits at its gate or for a decision no more, and
    /// [`Self::close_request`] knew no entry that said so: each kept from before Postil last
    /// started is marked read. Not those of an agent's own request, nor one raised since, which
    /// tells of another pipeline of the item.
    pub(crate) fn close_pipeline_waits(&self, repo_path: &str, item: (WorkKind, u64)) {
        self.read_waits(
            repo_path,
            item,
            crate::autopilot::tells_of_a_pipeline_s_wait,
        );
    }

    /// Marks read each unread entry of an item of `repo_path` that `tells` picks, but those of a
    /// request that still waits.
    fn read_waits(
        &self,
        repo_path: &str,
        (kind, number): (WorkKind, u64),
        tells: fn(&HubEvent) -> bool,
    ) {
        let canonical = canonical_or_raw(repo_path);
        let ids: Vec<String> = {
            let inner = lock(&self.inner);
            // An entry keeps the path as its item writes it, which may not be the canonical one.
            let of_repo = |path: &str| path == repo_path || canonical_or_raw(path) == canonical;
            inner
                .events
                .iter()
                .filter(|event| !event.read && event.kind == kind && event.number == number)
                .filter(|event| tells(event) && of_repo(&event.repo_path))
                .filter(|event| !inner.waits.values().any(|raised| *raised == event.id))
                .map(|event| event.id.clone())
                .collect()
        };
        for id in ids {
            self.mark_events_read(Some(&id));
        }
    }

    /// Adds `event_kind` of `item` (its kind and number) of `repo_path` as the snapshot holds
    /// it to the events feed, saves the feed and tells the pages. An event Postil raises for a
    /// change of its own on GitHub (`summary` `None`) is read already, as the engineer made it
    /// and is not to be told of it (nor is a desktop notification sent for it); one said in
    /// words of its own is for the engineer to read. Returns it with the repository's items;
    /// `None`, with nothing added, for a repository that is not selected or was never synced,
    /// as a sync raises nothing for it either, and for an item the snapshot does not hold.
    fn add_event(
        &self,
        repo_path: &str,
        (kind, number): (WorkKind, u64),
        event_kind: HubEventKind,
        summary: Option<String>,
    ) -> Option<(HubEvent, Vec<HubItem>)> {
        let canonical = canonical_or_raw(repo_path);
        let writing_events = lock(&self.events_writes);
        let (event, items, to_save) = {
            let mut guard = lock(&self.inner);
            let inner = &mut *guard;
            let key = inner.state_key(&canonical, repo_path)?;
            if !inner.repos.iter().any(|r| r.selected && r.path == key) {
                return None;
            }

            let state = inner.by_path.get(key)?;
            if !state.has_synced_once || state.unwatched {
                return None;
            }

            let item = state.items.iter().find(|i| i.is(kind, number))?;
            let mut event = events::make_event(item, event_kind, now_secs(), &mut inner.event_seq);
            match summary {
                Some(summary) => event.summary = summary,
                None => event.read = true,
            }

            inner.events.push_many(vec![event.clone()]);
            (event, state.items.clone(), inner.events.snapshot())
        };
        self.save_events(to_save, &[]);

        drop(writing_events);
        (self.notify)();

        Some((event, items))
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
        let (key, to_save) = {
            let mut inner = lock(&self.inner);
            let Some(key) = inner.state_key(&canonical, repo_path) else {
                return;
            };
            let Some(state) = inner.by_path.get_mut(key) else {
                return;
            };
            let Some(slot) = state.items.iter_mut().find(|i| find(i)) else {
                return;
            };
            change(slot);
            (key, state.cache_snapshot())
        };
        self.save_cache(key, to_save.as_ref());

        drop(writing);
        (self.notify)();
    }

    /// Syncs selected monitored repositories whose cache is older than the `pace`'s interval and
    /// whose backoff window has elapsed, using conditional `ETag` (`304 Not Modified`) checks to
    /// avoid unnecessary full issue/PR fetches, as often as the `pace` lets them
    /// ([`SyncPace::full_refresh_secs`]). One under way is not synced again until it ends.
    pub(crate) fn sync_due(&self, pace: SyncPace, use_memory: bool) {
        self.follow_file();

        let interval_secs = pace.interval_secs;
        let due_paths: Vec<String> = {
            let mut inner = lock(&self.inner);
            inner.pace = Some(pace);

            // Under the lock, as in `next_due_wait`.
            let now = now_secs();
            inner
                .watchable()
                .filter(|repo| {
                    inner
                        .by_path
                        .get(&repo.path)
                        .is_none_or(|state| state.is_due(now, interval_secs))
                })
                .map(|repo| repo.path.clone())
                .collect()
        };
        self.sync_paths(due_paths, use_memory, false);
    }

    /// Returns a cached [`Repo`] handle for `path` when the directory still exists, opening and
    /// caching it on first access. Avoids spawning `git rev-parse` and `git remote get-url` on
    /// every `/api/hub` request.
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

    /// The [`Repo`] at `path`: the handle kept for it ([`Self::cached_repo`]), or one opened
    /// now, whose error says why it does not open. A sync, a Re-evaluate and an issue made reuse
    /// the kept one, rather than run `git` each time to open it and read its `origin`.
    fn open_repo(&self, path: &str) -> Result<Arc<Repo>> {
        match self.cached_repo(path) {
            Some(repo) => Ok(repo),
            None => Ok(Arc::new(Repo::open(Path::new(path))?)),
        }
    }

    /// Adds a local git repository path to the monitored list (idempotent; marks it selected).
    ///
    /// # Errors
    ///
    /// [`Error::NotARepository`] / [`Error::NotAFolder`] if `path` is not a valid git repo.
    pub(crate) fn add_repo(&self, path: &Path, use_memory: bool) -> Result<()> {
        self.list_and_sync(&Arc::new(Repo::open(path)?), use_memory);

        Ok(())
    }

    /// Lists `repo`, selected, and syncs it.
    fn list_and_sync(&self, repo: &Arc<Repo>, use_memory: bool) {
        self.list_repo(repo, true);
        self.sync_repo(&repo.root().to_string_lossy(), use_memory);
        self.wake_scheduler();
    }

    /// Makes `new` on GitHub for `repo`, which has no remote, as its `origin`, pushes what
    /// `shown` names, and lists `repo` on the Hub. Nothing is committed: what is not in a commit
    /// stays on this machine. Once `origin` is set, what fails is told in the outcome, not as an
    /// error, since asking again would only find the name taken.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `repo` has a remote already, no checkout `gh` takes, or
    /// something else checked out than `shown`; the git errors, and those of
    /// [`github::create_repo`].
    pub(crate) fn publish_repo(
        &self,
        repo: &Arc<Repo>,
        new: &github::NewRepo<'_>,
        shown: &CheckedOut,
        use_memory: bool,
    ) -> Result<PublishOutcome> {
        let refused = |why: &str| Error::BadRequest(format!("{} {why}", repo.name()));
        if !repo.has_no_remote()? {
            return Err(refused("has a remote already"));
        }
        let checkout = repo
            .main_checkout()
            .ok_or_else(|| refused("has no main checkout to create a repository from"))?;

        // The engineer agreed to push what the page showed: maybe to a public repository.
        let CheckedOut { branch, head } = shown;
        if (&repo.branch()?, &repo.head()?) != (branch, head) {
            return Err(refused(
                "changed since this was shown: close it and open it again to see what is pushed",
            ));
        }

        let (gh, search_path) = self.gh_for("gh repo create")?;
        let (url, push_error) = match github::create_repo(&gh, &checkout, &search_path, new) {
            Ok(url) => {
                let pushed = match head {
                    Some(commit) if !branch.is_empty() => {
                        repo.push_first("origin", commit, branch, &search_path)
                    }
                    _ => Ok(()),
                };
                (url, pushed.err())
            }
            // `gh` ended badly, but after it had made the repository and set `origin`.
            Err(error) if repo.has_no_remote().is_ok_and(|none| !none) => (None, Some(error)),
            Err(error) => return Err(error),
        };
        if push_error.is_none() {
            // A convenience for the engineer's own `git pull`: Postil falls back to `origin`.
            // Fails when nothing was pushed, as there is nothing to track yet.
            drop(repo.track(branch, "origin"));
        }

        self.list_and_sync(repo, use_memory);

        Ok(PublishOutcome {
            url,
            push_error: push_error.map(|error| error_chain(&error)),
        })
    }

    /// Lists `repo`, the project the engineer just opened, selected, when the Hub does not list
    /// it yet and its `origin` is on GitHub ([`syncs_with_github`]), and wakes the scheduler,
    /// whose sync of it is a first, with no events. One listed already, selected or not, stays
    /// as it is: opening a project neither selects it nor costs a fetch. Returns whether it was
    /// listed now.
    pub(crate) fn watch_opened(&self, repo: &Arc<Repo>) -> bool {
        // Most opens are of a listed project: the file is read, without its lock, and that is
        // all. One the other window removed meanwhile is listed again, as opening it asks.
        self.follow_file();
        if self.is_monitored(&repo.root().to_string_lossy())
            || !syncs_with_github(repo)
            || self.lists_its_clone(repo)
        {
            return false;
        }

        let listed = self.list_repo(repo, false);
        if listed {
            self.wake_scheduler();
            (self.notify)();
        }

        listed
    }

    /// Whether the Hub lists another working tree of `repo`'s clone: the clone itself when
    /// `repo` is a linked worktree of it, or a worktree of the clone `repo` is. Its issues and
    /// pull requests are listed already, and listing `repo` too would show each of them twice
    /// and sync them twice.
    fn lists_its_clone(&self, repo: &Repo) -> bool {
        let Some(shared) = repo.shared_git_dir() else {
            return false;
        };
        let paths: Vec<String> = lock(&self.inner)
            .repos
            .iter()
            .map(|r| r.path.clone())
            .collect();
        paths.iter().any(|path| {
            self.cached_repo(path)
                .is_some_and(|listed| listed.shared_git_dir().as_ref() == Some(&shared))
        })
    }

    /// Lists `repo` selected, under the file's lock, with the list as the file holds it, and
    /// shows its cached items at once. One listed already is selected when `select_listed`
    /// says so, else left as it is. Returns whether it was listed now.
    fn list_repo(&self, repo: &Arc<Repo>, select_listed: bool) -> bool {
        let canonical = repo.root().to_string_lossy().into_owned();
        let cached = load_repo_cache(repo);
        let mut listed_now = false;
        self.change_list(|inner| {
            let listed = inner.repos.iter_mut().find(|r| r.path == canonical);
            let listed_at = listed.as_ref().map(|r| r.added_at);
            match listed {
                Some(_) if !select_listed => return false,
                Some(listed) => listed.selected = true,
                None => inner.repos.push(MonitoredRepo {
                    path: canonical.clone(),
                    selected: true,
                    added_at: now_secs(),
                }),
            }

            listed_now = listed_at.is_none();
            inner.repo_cache.insert(canonical.clone(), Arc::clone(repo));
            if let Some(cache) = cached {
                // Shown at once; but a cache written before the repository was listed
                // (removed, maybe long ago, and added again here or in another window) makes
                // its first sync a first, raising no events for all that changed since, as
                // `hydrate` has it.
                let trusted = listed_at.is_some_and(|at| cache.synced_at >= at);
                inner
                    .by_path
                    .entry(canonical)
                    .or_insert_with(|| RepoSyncState::from_cache(cache, trusted));
            }

            true
        });

        listed_now
    }

    /// Makes `change` to the monitored list as the file holds it, under the file's lock, and
    /// saves the list when `change` says it is to be saved.
    fn change_list(&self, change: impl FnOnce(&mut Inner) -> bool) {
        let held = self.lock_file();
        let mut inner = lock(&self.inner);
        let added = self.reread(&mut inner);
        if change(&mut inner) {
            self.save_locked(&mut inner, held.as_ref());
        }

        drop(inner);
        drop(held);
        self.finish_reread(added);
    }

    /// Removes `path` from the monitored list.
    pub(crate) fn remove_repo(&self, path: &str) {
        let canonical = canonical_or_raw(path);
        let matches = |listed: &str| {
            listed == path || listed == canonical || canonical_or_raw(listed) == canonical
        };
        let held = self.lock_file();
        let writing_events = lock(&self.events_writes);
        let mut inner = lock(&self.inner);
        let seen_before = inner.seen;
        let mut added = self.reread(&mut inner);
        let reread_changed = inner.seen != seen_before;

        // Collect every stored key that resolves to the same directory (e.g., symlink or
        // case-insensitive filesystem differences between `recent.json`, `hub.json`, and
        // `hub-events.json`) so all caches and events for it are dropped together.
        let stored = inner
            .repos
            .iter()
            .map(|r| r.path.clone())
            .chain(inner.by_path.keys().cloned())
            .chain(inner.repo_cache.keys().cloned())
            .chain(inner.events.all().into_iter().map(|ev| ev.repo_path))
            .filter(|stored| matches(stored));
        let mut matched_paths = Vec::new();
        for stored in stored.chain([path.to_owned(), canonical.clone()]) {
            if !matched_paths.contains(&stored) {
                matched_paths.push(stored);
            }
        }

        let listed_before = inner.repos.len();
        inner.repos.retain(|r| !matched_paths.contains(&r.path));
        let had_repo = inner.repos.len() != listed_before;
        for key in &matched_paths {
            inner.by_path.remove(key);
            inner.repo_cache.remove(key);
        }

        let mut dropped_here = false;
        for key in &matched_paths {
            dropped_here |= inner.events.retain_repo_removed(key, &canonical);
        }

        // Combine any `reread` event drop with this removal into a single post-removal save so
        // `finish_reread` cannot write a pre-removal snapshot back onto disk.
        // Saved even when nothing was dropped here: the file may hold events of the repository
        // that another window recorded and this one never read.
        let reread_removed = added.events_to_save.take().map(|(_, repos)| repos);
        let mut removed = reread_removed.unwrap_or_default();
        removed.extend(matched_paths);
        let events_to_save = inner.events.snapshot();

        self.save_locked(&mut inner, held.as_ref());
        drop(inner);
        drop(held);
        self.save_events(events_to_save, &removed);

        drop(writing_events);
        self.finish_reread(added);
        if had_repo || dropped_here || reread_changed {
            (self.notify)();
        }
    }

    /// Selects or unselects `path` for the active priority queue filter.
    pub(crate) fn set_selected(&self, path: &str, selected: bool) {
        let canonical = canonical_or_raw(path);
        self.change_list(|inner| {
            let listed = inner
                .repos
                .iter_mut()
                .find(|r| r.path == path || r.path == canonical);
            let Some(repo) = listed else {
                return false;
            };

            repo.selected = selected;
            if !selected {
                let path = repo.path.clone();
                inner.by_path.entry(path).or_default().unwatched = true;
            }

            true
        });
        if selected {
            self.wake_scheduler();
        }
    }

    /// Selects or unselects all monitored repositories.
    pub(crate) fn set_all_selected(&self, selected: bool) {
        self.change_list(|inner| {
            for repo in &mut inner.repos {
                repo.selected = selected;
                if !selected {
                    let path = repo.path.clone();
                    inner.by_path.entry(path).or_default().unwatched = true;
                }
            }

            true
        });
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

    /// Whether the sync of `path` that just ended was asked for once more after its fetch began: it
    /// may have read GitHub before the change that asked. One that failed is retried in its time.
    fn takes_another(&self, path: &str) -> bool {
        let mut inner = lock(&self.inner);
        let Some(state) = inner.by_path.get_mut(path) else {
            return false;
        };
        let asked = std::mem::take(&mut state.asked_again);

        asked && state.full_fetch_wanted && state.error.is_none()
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
                        entry.asked_again = true;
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
        let mut any_spawned = false;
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
                        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            manager.run_sync(&path, generation, use_memory, force);
                        }));
                        if res.is_err() {
                            let mut inner = lock(&manager.inner);
                            if let Some(state) = inner.state_of_sync(&path, generation) {
                                state.syncing = false;
                                state.failed("hub sync worker panicked".to_owned());
                            }

                            drop(inner);
                            (manager.notify)();
                        }
                        if manager.takes_another(&path) {
                            manager.sync_paths(vec![path], use_memory, true);
                        }
                    }
                });
            any_spawned |= spawned.is_ok();
        }

        if !any_spawned {
            for (path, generation) in std::mem::take(&mut *lock(&queue)) {
                if let Some(state) = lock(&self.inner).state_of_sync(&path, generation) {
                    state.syncing = false;
                    state.error = Some("failed to spawn sync worker thread".to_owned());
                }
            }
            (self.notify)();
        }
    }

    /// Triggers a forced background sync for one monitored repository, as [`Self::sync_all`]
    /// does for each: one already under way is followed by a full fetch.
    pub(crate) fn sync_repo(&self, path: &str, use_memory: bool) {
        self.follow_file();
        self.sync_paths(vec![path.to_owned()], use_memory, true);
    }

    /// Stores a completed background AI evaluation on an open item when its revision still
    /// matches `eval.issue_revision`, updates its priority/lane, persists the repo cache, and
    /// notifies the UI. Returns `Applied` when stored or `SupersededOrMissing` when the item was
    /// closed or updated on GitHub while the evaluation was in flight.
    pub(crate) fn set_ai_evaluation(
        &self,
        repo_path: &str,
        kind: WorkKind,
        number: u64,
        mut eval: IssueEvaluation,
    ) -> eval::AiEvalApply {
        let canonical = canonical_or_raw(repo_path);
        let writing = lock(&self.cache_writes);
        let (key, to_save) = {
            let mut inner = lock(&self.inner);
            let Some(key) = inner.state_key(&canonical, repo_path) else {
                return eval::AiEvalApply::SupersededOrMissing;
            };
            let Some(state) = inner.by_path.get_mut(key) else {
                return eval::AiEvalApply::SupersededOrMissing;
            };

            // The agent's word for which issue this one repeats is kept only when it names
            // an older issue that is open here now.
            eval.duplicate_of =
                eval::valid_duplicate(kind, number, eval.duplicate_of, &state.items);
            let slot = state.items.iter_mut().find(|i| i.is(kind, number));
            let Some(slot) = slot.filter(|slot| slot.revision == eval.issue_revision) else {
                return eval::AiEvalApply::SupersededOrMissing;
            };

            slot.apply_ai_evaluation(eval);
            (key, state.cache_snapshot())
        };
        self.save_cache(key, to_save.as_ref());

        drop(writing);
        (self.notify)();

        // Cloned first, so the listener runs with no lock of the Hub held.
        let listener = lock(&self.on_evaluated).clone();
        if kind == WorkKind::Issue
            && let Some(listener) = listener
            && let Some(item) = self.find_item(key, kind, number)
        {
            listener(&item);
        }

        eval::AiEvalApply::Applied
    }

    /// Stores what an evaluation tells the reviewer of `read`, a pull request as the evaluation
    /// read it, unless it is at another commit or on another base by now.
    pub(crate) fn set_pr_brief(&self, read: &HubItem, brief: &brief::PrBrief) {
        self.change_item(
            &read.repo_path,
            |item| {
                item.is(WorkKind::PullRequest, read.number)
                    && item.head_oid == read.head_oid
                    && item.base_ref == read.base_ref
            },
            |slot| slot.brief = Some(brief.clone()),
        );
    }

    /// Notes that the engineer reviewed pull request `number` of `repo_path`, whatever they said
    /// of it: nobody waits for them any more. The next sync reads GitHub in full.
    pub(crate) fn note_reviewed(&self, repo_path: &str, number: u64) {
        let canonical = canonical_or_raw(repo_path);
        {
            let mut inner = lock(&self.inner);
            if let Some(key) = inner.state_key(&canonical, repo_path)
                && let Some(state) = inner.by_path.get_mut(key)
            {
                state.want_full_fetch();
                state.reviewed_here.retain(|&(known, _)| known != number);
                state.reviewed_here.push((number, now_secs()));
            }
        }

        self.change_item(
            repo_path,
            |item| item.is(WorkKind::PullRequest, number) && item.review_asked == Some(true),
            |slot| slot.review_asked = Some(false),
        );
    }

    /// Stores what the engineer said of pull request `number` of `repo_path`, unless it is at
    /// another commit by now. GitHub's word on it is read once it is noted
    /// ([`Self::note_reviewed`]).
    pub(crate) fn set_own_review(&self, repo_path: &str, number: u64, review: &OwnReview) {
        self.change_item(
            repo_path,
            |item| {
                item.is(WorkKind::PullRequest, number)
                    && item.head_oid.as_deref() == Some(&review.head_oid)
            },
            |slot| slot.own_review = Some(review.clone()),
        );
    }

    /// Returns all currently cached open issues and pull requests across selected monitored
    /// repositories, each issue stamped with any open pull request in the same repository that
    /// already closes it.
    pub(crate) fn open_items_for_eval(&self) -> Vec<HubItem> {
        let per_repo = lock(&self.inner).items_of_selected();

        let mut out = Vec::new();
        for mut repo_items in per_repo {
            stamp_linked_prs(&mut repo_items);
            out.append(&mut repo_items);
        }

        out
    }

    /// The open issues of `repo_path` other than `except`, newest first and `limit` at most,
    /// each as its number and title: what an evaluation is given to tell a duplicate by.
    pub(crate) fn other_open_issues(
        &self,
        repo_path: &str,
        except: u64,
        limit: usize,
    ) -> Vec<(u64, String)> {
        let mut issues = self
            .read_state(repo_path, |state| {
                state
                    .items
                    .iter()
                    .filter(|item| item.kind == WorkKind::Issue && item.number != except)
                    .map(|item| (item.number, item.title.clone()))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        issues.sort_unstable_by_key(|(number, _)| std::cmp::Reverse(*number));
        issues.truncate(limit);

        issues
    }

    /// Whether issue `number` of `repo_path` is open, as the last sync listed it.
    pub(crate) fn is_open_issue(&self, repo_path: &str, number: u64) -> bool {
        self.read_state(repo_path, |state| {
            state
                .items
                .iter()
                .any(|item| item.is(WorkKind::Issue, number))
        })
        .unwrap_or(false)
    }

    /// Cheap check (no repo opening or pipeline disk I/O) for whether any selected repository
    /// currently holds an open issue without a linked open pull request, or a pull request
    /// that lacks its brief.
    pub(crate) fn has_item_to_evaluate(&self) -> bool {
        let per_repo = lock(&self.inner).items_of_selected();
        per_repo.into_iter().any(|repo_items| {
            let linked = linked_prs_by_issue(&repo_items);
            repo_items.iter().any(|item| match item.kind {
                WorkKind::Issue => !linked.contains_key(&item.number),
                WorkKind::PullRequest => brief::lacks_brief(item),
            })
        })
    }

    /// Returns the best open pull request cached in `repo_path` that closes `issue_number`,
    /// regardless of whether the issue itself is present in the Hub cache.
    pub(crate) fn linked_pr_for_issue(
        &self,
        repo_path: &str,
        issue_number: u64,
    ) -> Option<HubLinkedPr> {
        let prs = self.read_state(repo_path, RepoSyncState::prs)?;

        linked_prs_by_issue(&prs).remove(&issue_number)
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
        let (key, existing) = {
            let inner = lock(&self.inner);
            inner.state_key(&canonical, repo_path).and_then(|key| {
                inner.by_path[key]
                    .items
                    .iter()
                    .find(|i| i.is(kind, number))
                    .cloned()
                    .map(|item| (key.to_owned(), item))
            })
        }
        .ok_or_else(|| Error::BadRequest(format!("item #{number} not found in {repo_path}")))?;

        let repo = self.open_repo(&key)?;
        let components = repo_components(&repo);
        let query = recall_query(&existing.title, &existing.labels);
        let (memories, memories_checked) = self.recall_now(&repo, &query, 4, use_memory);
        let mut updated = re_score_item(existing, memories, &components);
        updated.memories_checked = memories_checked;

        let writing = lock(&self.cache_writes);
        let mut to_save = None;
        let mut prs = Vec::new();
        if let Some(state) = lock(&self.inner).by_path.get_mut(&key) {
            if let Some(slot) = state.items.iter_mut().find(|i| i.is(kind, number)) {
                // The item as it is now is scored with the memories found, not the copy
                // read before the recall: a sync may have landed meanwhile with a newer
                // revision, or a CI log been stored on it, which the copy would put back
                // without. At a newer revision (retitled, relabelled), the recall asked
                // after the old one: the item keeps its own memories and is asked again.
                let same_revision = slot.revision == updated.revision;
                let memories = if same_revision {
                    updated.memories
                } else {
                    slot.memories.clone()
                };
                updated = re_score_item(slot.clone(), memories, &components);
                updated.memories_checked = same_revision && memories_checked;
                *slot = updated.clone();
            }

            to_save = state.cache_snapshot();
            prs = state.prs_to_link(kind);
        }
        if let Some(snapshot) = &to_save {
            save_snapshot(&repo, snapshot);
        }

        drop(writing);
        stamp_link(&mut updated, &prs);
        (self.notify)();

        Ok(updated)
    }

    /// What `hippius-mem` recalls now for `query`, an item of `repo`'s ([`recall_query`]), `limit`
    /// memories at most, and whether the recall was made: none is without `use_memory`, and one
    /// that failed leaves the item to ask again.
    fn recall_now(
        &self,
        repo: &Repo,
        query: &str,
        limit: usize,
        use_memory: bool,
    ) -> (Vec<HubMemoryHit>, bool) {
        if !use_memory {
            return (Vec::new(), false);
        }

        let memory_repo = repo.memory_name();
        let recalled = self.memory.recall_for_hub_repo(&HubRecallRequest {
            repo_dir: repo.root(),
            repo_name: memory_repo.as_deref(),
            query,
            limit,
            wait_for_check: false,
        });

        recalled.map_or_else(|_| (Vec::new(), false), |memories| (memories, true))
    }

    /// The path the repository at `repo_path` is listed under.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when the Hub does not list it.
    fn listed_path(&self, repo_path: &str) -> Result<String> {
        let canonical = canonical_or_raw(repo_path);

        lock(&self.inner)
            .listed_path(&canonical, repo_path)
            .map(str::to_owned)
            .ok_or_else(|| Error::BadRequest(format!("repository is not in Hub: {repo_path}")))
    }

    /// `gh`, and the search path it was found on, for `command` (`gh issue create`).
    ///
    /// # Errors
    ///
    /// [`Error::GitHub`] when `gh` is not installed.
    fn gh_for(&self, command: &str) -> Result<(PathBuf, std::ffi::OsString)> {
        let search_path = self.agents.wait();
        let gh = agents::find_program("gh", &search_path).ok_or_else(|| Error::GitHub {
            command: command.to_owned(),
            message: GH_MISSING.to_owned(),
        })?;

        Ok((gh, search_path))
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

        let key = self.listed_path(repo_path)?;
        let repo = self.open_repo(&key)?;
        let (gh, search_path) = self.gh_for("gh issue create")?;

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
        let components = repo_components(&repo);
        let query = recall_query(&created.title, &created.labels);
        let (memories, memories_checked) = self.recall_now(&repo, &query, 3, use_memory);
        let mut item = evaluate_issue(&key, &repo_name, created, memories, &components);
        item.memories_checked = memories_checked;

        // The file's lock only when the list is to change (the repository to be selected): it
        // may wait as long as another window holds it, and making an issue need not. Whether
        // it must is known only once the list is read again under the other locks; then they
        // are let go, the file's lock taken first, as the lock order has it, and all done
        // again under it: a save without it could undo the other window's change.
        let mut needs_select = false;
        let kept = loop {
            let held = if needs_select { self.lock_file() } else { None };
            let writing = lock(&self.cache_writes);
            let (kept, added) = self.keep_created(&key, &item, needs_select, held.as_ref());
            if let Kept::Listed(Some(snapshot)) = &kept {
                save_snapshot(&repo, snapshot);
            }

            drop(writing);
            drop(held);
            self.finish_reread(added);
            if !matches!(kept, Kept::LockFirst) {
                break kept;
            }

            // Unselected meanwhile: again, with the file's lock.
            needs_select = true;
        };
        if matches!(kept, Kept::Listed(_)) {
            (self.notify)();
        }

        Ok(item)
    }

    /// Closes GitHub issue `number` in a monitored repository via `gh issue close`, optionally
    /// posts an explanatory comment via `gh issue comment`, and removes the closed issue from the
    /// local Hub cache immediately.
    ///
    /// Closing runs before commenting so a permission/not-found failure never leaves a stray
    /// "closing this issue" comment on an open issue. If closing succeeds and commenting fails,
    /// the issue is still removed from the Hub cache and `comment_error` carries the reason.
    ///
    /// # Errors
    ///
    /// Returns [`Error::BadRequest`] for an invalid issue number or unmonitored repository, or
    /// [`Error::GitHub`] when `gh` is unavailable or fails to close the issue.
    pub(crate) fn close_issue(
        &self,
        repo_path: &str,
        number: u64,
        reason: github::IssueCloseReason,
        comment: &str,
    ) -> Result<CloseIssueOutcome> {
        if number == 0 {
            return Err(Error::BadRequest(
                "issue number must be positive".to_owned(),
            ));
        }

        let comment = comment.trim_end();
        if comment.chars().count() > MAX_GITHUB_COMMENT_CHARS {
            return Err(Error::BadRequest(format!(
                "closing comment exceeds GitHub's {MAX_GITHUB_COMMENT_CHARS}-character limit"
            )));
        }

        let key = self.listed_path(repo_path)?;
        let repo = self.open_repo(&key)?;
        let (gh, search_path) = self.gh_for("gh issue close")?;

        github::close_issue(&gh, repo.root(), &search_path, number, reason)?;

        let (comment_url, comment_error) = if comment.is_empty() {
            (None, None)
        } else {
            match github::comment_issue(&gh, repo.root(), &search_path, number, comment) {
                Ok(url) => ((!url.is_empty()).then_some(url), None),
                Err(err) => (None, Some(error_chain(&err))),
            }
        };

        let writing = lock(&self.cache_writes);
        let to_save = {
            let mut inner = lock(&self.inner);
            inner.by_path.get_mut(&key).and_then(|state| {
                let held = state.items.len();
                state.record_closed(WorkKind::Issue, number);
                state.want_full_fetch();

                (state.items.len() != held)
                    .then(|| state.cache_snapshot())
                    .flatten()
            })
        };
        if let Some(snapshot) = &to_save {
            save_snapshot(&repo, snapshot);
        }

        drop(writing);
        (self.notify)();

        Ok(CloseIssueOutcome {
            comment_url,
            comment_error,
        })
    }

    /// Resolves the `inner.by_path` key matching `repo_path` (exact match first, then canonical
    /// fallback on both `repo_path` and stored keys so symlinked repo paths still match).
    fn resolve_state_key(
        by_path: &HashMap<String, RepoSyncState>,
        repo_path: &Path,
    ) -> Option<String> {
        let key_str = repo_path.to_string_lossy();
        if by_path.contains_key(key_str.as_ref()) {
            return Some(key_str.into_owned());
        }

        let canonical = repo_path.canonicalize().ok()?;
        let canonical_str = canonical.to_string_lossy();
        if by_path.contains_key(canonical_str.as_ref()) {
            return Some(canonical_str.into_owned());
        }

        by_path.keys().find_map(|k| {
            Path::new(k)
                .canonicalize()
                .ok()
                .filter(|c| c == &canonical)
                .map(|_| k.clone())
        })
    }

    /// The numbers of the open issues of `repo_path`; `None` while it was never synced, or when
    /// GitHub's list of them was cut, and so may lack an open one.
    pub(crate) fn open_issue_numbers(
        &self,
        repo_path: &Path,
    ) -> Option<std::collections::HashSet<u64>> {
        let inner = lock(&self.inner);
        let key = Self::resolve_state_key(&inner.by_path, repo_path)?;
        let state = inner.by_path.get(&key)?;
        if !state.has_synced_once || !state.list_cut.is_whole(WorkKind::Issue) {
            return None;
        }

        Some(
            state
                .items
                .iter()
                .filter(|item| item.kind == WorkKind::Issue)
                .map(|item| item.number)
                .collect(),
        )
    }

    /// Whether issue `number` of `repo_path` is known to be closed: its open issues were read, all
    /// of them, and it is not among them.
    pub(crate) fn is_issue_closed(&self, repo_path: &Path, number: u64) -> bool {
        self.open_issue_numbers(repo_path)
            .is_some_and(|open| !open.contains(&number))
    }

    /// Immediately removes a merged pull request (and, when it `closes_issues`, those linked to
    /// it) from the cached Hub list for `repo_path`, records them in `pending_closed` so an
    /// in-flight sync cannot resurrect them, saves the cache, and notifies listeners. Returns
    /// all closed issue numbers discovered for that PR (union of `extra_issues`, the PR's
    /// closing/linked issues, and any cached issue whose `linked_pr` pointed to `pr_number`).
    pub(crate) fn prune_merged_pr(
        &self,
        repo_path: &Path,
        pr_number: Option<u64>,
        extra_issues: &[u64],
        closes_issues: bool,
    ) -> Vec<u64> {
        if pr_number.is_none() && extra_issues.is_empty() {
            return Vec::new();
        }

        let mut closed_issues: Vec<u64> = extra_issues.to_vec();
        let writing = lock(&self.cache_writes);
        let mut found = false;
        let mut to_save = None;
        {
            let mut inner = lock(&self.inner);
            let key = Self::resolve_state_key(&inner.by_path, repo_path);
            if let Some(state) = key.and_then(|key| inner.by_path.get_mut(&key)) {
                found = true;
                let named = pr_number.filter(|_| closes_issues);
                for issue in named.map_or_default(|pr| state.issues_closed_by(pr)) {
                    if !closed_issues.contains(&issue) {
                        closed_issues.push(issue);
                    }
                }

                let held = state.items.len();
                if let Some(pr) = pr_number {
                    state.record_closed(WorkKind::PullRequest, pr);
                    state.merged_here.push(pr);
                }
                for &issue in &closed_issues {
                    state.record_closed(WorkKind::Issue, issue);
                }
                state.want_full_fetch();

                if state.items.len() != held {
                    to_save = state.cache_snapshot();
                }
            }
        }
        if let Some(snapshot) = &to_save
            && let Ok(repo) = Repo::open(repo_path)
        {
            save_snapshot(&repo, snapshot);
        }

        drop(writing);
        if found {
            (self.notify)();
        }

        closed_issues
    }

    /// Immediately inserts a newly opened pull request into the cached Hub item list for
    /// `repo_path` (when monitored in Hub), records it in `pending_created` so an in-flight sync
    /// cannot drop it while GitHub's list catches up, saves the cache when already synced once,
    /// and notifies listeners. Returns the matched Hub repository key so the caller can trigger a
    /// background sync to hydrate full GitHub metadata and checks.
    pub(crate) fn record_opened_pr(
        &self,
        repo_path: &Path,
        opened: &crate::run::OpenedPullRequest,
    ) -> Option<String> {
        self.follow_file();

        let canonical = repo_path.canonicalize().ok();
        let raw_str = repo_path.to_string_lossy();
        let writing = lock(&self.cache_writes);
        let (matched_key, inserted, to_save) = {
            let mut inner = lock(&self.inner);
            let key = inner
                .repos
                .iter()
                .find(|r| {
                    r.path == raw_str.as_ref()
                        || canonical.as_ref().is_some_and(|c| {
                            c.to_string_lossy() == r.path
                                || Path::new(&r.path).canonicalize().ok().as_ref() == Some(c)
                        })
                })
                .map(|r| r.path.clone())?;
            let state = inner.by_path.entry(key.clone()).or_default();
            state.want_full_fetch();

            // If `gh pr create` recovered an already-existing PR that Hub already tracks (e.g. a
            // non-draft PR with real checks/reviews), keep the richer entry intact and just mark
            // the repo for an immediate full refresh so we never emit a bogus draft->ready event.
            let already_tracked = state
                .items
                .iter()
                .any(|held| held.is(WorkKind::PullRequest, opened.number));
            if already_tracked {
                (key, false, None)
            } else {
                let repo_name = Path::new(&key)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&key)
                    .to_owned();
                let mut item = evaluate_pr(
                    &key,
                    &repo_name,
                    github::GhPr {
                        number: opened.number,
                        title: opened.title.clone(),
                        body: opened.body.clone(),
                        url: opened.url.clone(),
                        head_ref: opened.head_ref.clone(),
                        head_oid: opened.head_oid.clone(),
                        base_ref: opened.base_ref.clone(),
                        is_draft: opened.is_draft,
                        changed_files: opened.changed_files,
                        ..github::GhPr::default()
                    },
                    Vec::new(),
                    &[],
                );
                item.linked_issues = pr_closing_issues(&item);
                state.record_created(item);
                let snapshot = state
                    .has_synced_once
                    .then(|| state.cache_snapshot())
                    .flatten();
                (key, true, snapshot)
            }
        };
        self.save_cache(&matched_key, to_save.as_ref());

        drop(writing);
        if inserted {
            (self.notify)();
            // In the snapshot already, so no sync will make the event of its opening. A draft
            // raises it too: Autopilot reviews a draft Postil opened before it is marked ready.
            self.raise_here(&matched_key, opened.number, HubEventKind::PrOpened);
        }

        Some(matched_key)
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
    ) -> (Kept, Reread) {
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
        state.record_created(item.clone());

        // A repository never synced is not made to look synced: its next sync stays due,
        // and no cache is written, which a restart would read as a whole snapshot of the
        // one issue made here (`has_synced_once`).
        (Kept::Listed(state.cache_snapshot()), added)
    }

    /// Whether `repo_path` is one of the repositories the Hub monitors.
    pub(crate) fn is_monitored(&self, repo_path: &str) -> bool {
        let canonical = canonical_or_raw(repo_path);

        lock(&self.inner)
            .listed_path(&canonical, repo_path)
            .is_some()
    }

    /// The path of every repository listed, selected or not, as `hub.json` has it now.
    pub(crate) fn listed_paths(&self) -> Vec<String> {
        self.follow_file();

        lock(&self.inner)
            .repos
            .iter()
            .map(|repo| repo.path.clone())
            .collect()
    }

    /// Each selected repository, and whether its snapshot is GitHub's as read in this process:
    /// watched, and a sync of it landed here, not only a cache from before the start. What
    /// Autopilot considers as it stands when it is turned on ([`Self::items_of`]).
    pub(crate) fn watched_repos(&self) -> Vec<(String, bool)> {
        let inner = lock(&self.inner);
        inner
            .repos
            .iter()
            .filter(|repo| repo.selected)
            .map(|repo| {
                let ready = inner.by_path.get(&repo.path).is_some_and(|state| {
                    state.has_synced_once && state.landed_here && !state.unwatched
                });
                (repo.path.clone(), ready)
            })
            .collect()
    }

    /// The open issues and pull requests of the repository at `repo_path` as its snapshot
    /// holds them, each issue stamped with the pull request that closes it; none when the Hub
    /// holds no snapshot of it.
    pub(crate) fn items_of(&self, repo_path: &str) -> Vec<HubItem> {
        let mut items = self
            .read_state(repo_path, |state| state.items.clone())
            .unwrap_or_default();
        stamp_linked_prs(&mut items);
        items
    }

    /// Whether the Hub holds a snapshot of `repo_path`'s issues and pull requests, so an item
    /// [`Self::find_item`] does not find is one that is gone (closed, merged), not one the Hub
    /// never saw.
    pub(crate) fn has_snapshot(&self, repo_path: &str) -> bool {
        self.read_state(repo_path, |state| state.has_synced_once) == Some(true)
    }

    /// What `read` makes of the state kept for the repository at `repo_path`
    /// ([`Inner::state_key`]); `None` when none is kept.
    fn read_state<T>(&self, repo_path: &str, read: impl FnOnce(&RepoSyncState) -> T) -> Option<T> {
        let canonical = canonical_or_raw(repo_path);
        let inner = lock(&self.inner);
        let key = inner.state_key(&canonical, repo_path)?;

        inner.by_path.get(key).map(read)
    }

    /// Stores `items` as the synced snapshot of `repo_path`, as a sync that fetched them would
    /// (in this window, and watched), and monitors the repository (selected) if it was not, as
    /// only a monitored one is synced.
    #[cfg(test)]
    pub(crate) fn seed_snapshot(&self, repo_path: &str, items: Vec<HubItem>) {
        self.seed(repo_path, items, true);
    }

    /// Stores `items` as `repo_path`'s snapshot as a start reads it from the repository's
    /// cache: trusted, but not synced in this process.
    #[cfg(test)]
    pub(crate) fn seed_cached_snapshot(&self, repo_path: &str, items: Vec<HubItem>) {
        self.seed(repo_path, items, false);
    }

    #[cfg(test)]
    fn seed(&self, repo_path: &str, items: Vec<HubItem>, landed_here: bool) {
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
        state.list_cut = events::ListCut::of(&items);
        state.items = items;
        state.has_synced_once = true;
        state.landed_here = landed_here;
        state.unwatched = false;
        state.last_synced.get_or_insert_with(now_secs);
    }

    /// Whether the checks of pull request `number` of `repo_path` are still to be told: Postil
    /// changed it, and no fetch has shown what the change started (the page's `settling`).
    pub(crate) fn is_settling(&self, repo_path: &str, number: u64) -> bool {
        let now = now_secs();
        self.read_state(repo_path, |state| {
            state
                .items
                .iter()
                .any(|item| item.is(WorkKind::PullRequest, number) && state.is_settling(item, now))
        })
        .unwrap_or(false)
    }

    /// Finds a cached Hub item by repo path, kind, and number (stamping `linked_pr` for issues).
    pub(crate) fn find_item(
        &self,
        repo_path: &str,
        kind: WorkKind,
        number: u64,
    ) -> Option<HubItem> {
        let (mut item, prs) = self.read_state(repo_path, |state| {
            let item = state.items.iter().find(|item| item.is(kind, number))?;

            Some((item.clone(), state.prs_to_link(kind)))
        })??;
        stamp_link(&mut item, &prs);

        Some(item)
    }

    /// Whether `item` is missing from `repo_path`'s snapshot only because a full list left it
    /// out, as it may be still open past its end ([`events::ListCut::may_hide`]). Not one just
    /// closed or merged here.
    pub(crate) fn may_be_past_the_end(&self, repo_path: &str, item: &HubItem) -> bool {
        let past = |state: &RepoSyncState| {
            let closed_here = |&(kind, number, _): &(WorkKind, u64, u64)| item.is(kind, number);

            state.list_cut.may_hide(item) && !state.pending_closed.iter().any(closed_here)
        };
        self.read_state(repo_path, past) == Some(true)
    }

    /// Whether the last sync says that `number` of `repo_path` is not open: its list, given
    /// whole, does not hold it. `false` while there is no snapshot to tell by.
    pub(crate) fn is_gone(&self, repo_path: &str, kind: WorkKind, number: u64) -> bool {
        let gone = |state: &RepoSyncState| {
            state.has_synced_once
                && state.list_cut.is_whole(kind)
                && !state.items.iter().any(|item| item.is(kind, number))
        };

        self.read_state(repo_path, gone) == Some(true)
    }

    /// Whether `gh` was found, and whether it is still being looked for.
    fn gh_standing(&self) -> (bool, bool) {
        match self.agents.find_program("gh") {
            agents::ProgramLookup::Found(_) => (true, false),
            agents::ProgramLookup::Scanning => (false, true),
            agents::ProgramLookup::Missing => (false, false),
        }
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
            cut_lists: Vec<WorkKind>,
            merged_here: Vec<u64>,
            /// A selected repository's items; none for another, which shows only its counts.
            items: Vec<HubItem>,
        }

        let (gh_available, gh_scanning) = self.gh_standing();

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
                        cut_lists: sync.map_or_default(|s| s.list_cut.cut_kinds()),
                        merged_here: sync.map_or_default(|s| s.merged_here.clone()),
                        items: if entry.selected {
                            sync.map_or_default(|s| s.shown_items(now_secs()))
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
            cut_lists,
            merged_here,
            items: mut repo_items,
        } in snapshot
        {
            let folder = Path::new(&entry.path);
            let opened = self.cached_repo(&entry.path);
            let exists = opened.is_some() || folder.is_dir();
            let name = opened
                .as_deref()
                .map_or_else(|| folder_name(&entry.path), Repo::name);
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
                cut_lists,
                merged_here,
                syncing,
                last_synced,
                error,
            });

            stamp_linked_prs(&mut repo_items);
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
            pipelines_not_saved: Vec::new(),
        }
    }

    /// Syncs `path` under one of the sync slots, then tells the pages and hands the events it
    /// raised to the listener. The slot is given back first: the listener may launch Autopilot's
    /// pipelines, waiting for `gh` and for the launches before it, and is no sync to count.
    fn run_sync(&self, path: &str, generation: u64, use_memory: bool, force: bool) {
        // Before a slot is taken: waiting for another window holds none of this one's.
        // Held until the sync has written what it read, and let go before the listener.
        let fetching = self.hold_fetch(path, force);
        let synced = {
            let _slot = self.sync_slots.take();
            self.sync_once(path, generation, use_memory, force)
        };

        drop(fetching);

        let Some(Synced {
            items,
            events,
            read_at,
            ..
        }) = synced
        else {
            return;
        };
        // Items only from a full fetch: one that found nothing new kept those it held.
        if !items.is_empty()
            && let Some(listener) = lock(&self.on_items).clone()
        {
            listener(path, &items, read_at);
        }

        // Before the events listener, which may take long: the page shows the sync's end at once.
        (self.notify)();
        if !events.is_empty()
            && let Some(listener) = lock(&self.on_events).clone()
        {
            listener(&events, &items);
        }
    }

    /// Fetches `path`'s items and stores them as its snapshot, cached on disk, with the events
    /// the change raised. Returns what it read and raised; `None` when the sync is no longer the
    /// repository's (it was removed meanwhile), and nothing was stored.
    fn sync_once(
        &self,
        path: &str,
        generation: u64,
        use_memory: bool,
        force: bool,
    ) -> Option<Synced> {
        let started = now_secs();
        let result = self.fetch_repo_items(path, generation, use_memory, force);
        if matches!(result, Ok(SyncFetch::Stale)) {
            return None;
        }

        // Before the events are saved: a repository the other window removed meanwhile has its
        // events dropped first, not written back.
        self.follow_file();

        let writing = lock(&self.cache_writes);
        let writing_events = lock(&self.events_writes);
        let mut synced = {
            let mut inner = lock(&self.inner);
            // One no longer listed has its events dropped below, as the other window removed it.
            let selected = inner
                .repos
                .iter()
                .find(|r| r.path == path)
                .is_none_or(|r| r.selected);

            let state = inner.state_of_sync(path, generation)?;
            state.syncing = false;
            let taken = std::mem::take(&mut state.full_fetch_taken);
            match result {
                Ok(SyncFetch::Stale) => return None,
                Ok(SyncFetch::Unchanged) => {
                    // Issues created during this sync are in `items` already, and nothing
                    // replaces `items` here: they stay pending until a full fetch lists them.
                    state.landed(now_secs());
                    // Selected, and GitHub says nothing changed since the snapshot: it is
                    // watched again from here. Left unwatched, the next full fetch would
                    // raise no events for what changed after this sync, while selected.
                    if selected {
                        state.unwatched = false;
                    }
                    Synced::default()
                }
                Ok(SyncFetch::Updated {
                    mut items,
                    cut,
                    etag,
                    ended,
                    adopted,
                }) => {
                    let now = now_secs();
                    merge_created(&mut state.pending_created, &mut items, now);
                    prune_closed(&mut state.pending_closed, &mut items, now);
                    keep_ready(&mut state.marked_ready, &mut items, now);

                    // What the items held as this sync lands, an excerpt stored while it
                    // fetched included: kept for a pull request at the same head.
                    carry_sync_state(&state.items, &mut items, use_memory);
                    let read_at = adopted.map_or(started, |(read_at, _)| read_at);
                    keep_own_reviews(&state.items, &mut items, read_at);
                    cache::end_requests(&mut state.reviewed_here, &mut items, read_at);
                    if state.has_synced_once && selected && !state.unwatched {
                        cache::await_requests(&state.items, &state.list_cut, &mut items);
                    }

                    let ts = now_secs();
                    let prev_items = std::mem::replace(&mut state.items, items.clone());
                    let prev_cut = std::mem::replace(&mut state.list_cut, cut.clone());

                    // Not selected (a Sync all takes every repository), or not since the last
                    // snapshot: it is brought up to date, and nothing it finds is news.
                    let watched = !std::mem::replace(&mut state.unwatched, !selected) && selected;
                    let had_synced = state.has_synced_once && watched;

                    state.has_synced_once = true;
                    state.landed(ts);
                    state.settle_ended(&ended, had_synced);

                    // Another window's full fetch, taken from the cache, is of when it was
                    // made; the cache holds it already, and is not written again.
                    let (heads_read_at, fetched_at) = adopted.unwrap_or((started, ts));
                    state.last_full_fetch = Some(fetched_at);
                    state.heads_read_at = Some(heads_read_at);
                    if etag.is_some() {
                        state.events_etag.clone_from(&etag);
                    }

                    let mut synced = Synced {
                        read_at: heads_read_at,
                        to_cache: adopted.is_none().then(|| (ts, state.sync_marks())),
                        ..Synced::default()
                    };
                    if had_synced {
                        synced.events = events::diff_items(
                            (&prev_items, &prev_cut),
                            (&items, &cut),
                            ts,
                            &mut inner.event_seq,
                        );
                        ended.say(&mut synced.events, ts, &mut inner.event_seq);
                        if !synced.events.is_empty() {
                            inner.events.push_many(synced.events.clone());
                            synced.events_to_save = inner.events.snapshot();
                        }
                    }
                    synced.items = items;
                    synced
                }
                Err(error) => {
                    state.failed(error);
                    // A full fetch asked for (`full_fetch_wanted`, taken as this one began)
                    // did not land: it is owed still, or the retry could trust an unchanged
                    // events feed and keep what the fetch was asked to replace. So is a
                    // forced one (Sync all), which takes no flag. One not asked for is not
                    // owed: the retry may take the shortcut as this sync could.
                    state.full_fetch_wanted |= taken || force;
                    Synced::default()
                }
            }
        };
        self.save_events(synced.events_to_save.take(), &[]);

        drop(writing_events);
        if let Some((ts, marks)) = synced.to_cache.take()
            && let Some(repo) = self.cached_repo(path)
        {
            save_repo_cache(&repo, ts, &synced.items, marks);
        }

        drop(writing);

        Some(synced)
    }

    /// Takes the lock on `path`'s fetch ([`cache::hold_fetch`]), held until what the sync
    /// reads is written: another window's sync of the repository waits for it, then takes what
    /// this one wrote rather than fetch again. A fetch asked for (`force`, Mark ready, a pull
    /// request followed) takes no other window's, so it waits for none: it takes the lock if
    /// it is free, and goes on without it if not. So does a sync while the other window is taken
    /// as stuck ([`RepoSyncState::fetch_lock_stuck`]).
    fn hold_fetch(&self, path: &str, force: bool) -> Option<std::fs::File> {
        // The search path is scanned before the lock is taken, not while it is held.
        self.agents.wait();

        let repo = self.cached_repo(path)?;
        let wait = {
            let inner = lock(&self.inner);
            let state = inner.by_path.get(path);
            let asked =
                force || state.is_some_and(|s| s.full_fetch_wanted || s.is_following(now_secs()));
            if asked || state.is_some_and(|s| s.fetch_lock_stuck) {
                Duration::ZERO
            } else {
                self.fetch_wait
            }
        };
        let held = cache::hold_fetch(&repo, wait);
        if let Some(state) = lock(&self.inner).by_path.get_mut(path) {
            if held.is_some() {
                state.fetch_lock_stuck = false;
            } else if !wait.is_zero() {
                state.fetch_lock_stuck = true;
            }
        }

        held
    }

    fn fetch_repo_items(
        &self,
        path: &str,
        generation: u64,
        use_memory: bool,
        force: bool,
    ) -> std::result::Result<SyncFetch, String> {
        let repo = self.open_repo(path).map_err(|e| error_chain(&e))?;
        let search_path = self.agents.wait();
        let Some(gh) = agents::find_program("gh", &search_path) else {
            return Err(GH_MISSING.to_owned());
        };

        let ((prev_by_key, ended_here), prev_etag, shortcut, adoptable, known_at) = {
            let mut inner = lock(&self.inner);
            let selected = inner.repos.iter().any(|r| r.path == path && r.selected);
            let full_refresh_secs = inner.full_refresh_secs();
            let Some(state) = inner.state_of_sync(path, generation) else {
                return Ok(SyncFetch::Stale);
            };

            let wanted = std::mem::take(&mut state.full_fetch_wanted);
            state.full_fetch_taken = wanted;
            let now = now_secs();
            let shortcut = !wanted
                && state.has_synced_once
                && state.etag_shortcut_allowed(now, full_refresh_secs);

            // A fetch asked for (Sync all, Mark ready, a pull request followed) reads GitHub
            // itself; another is the scheduler's, which another window's may stand in for.
            let asked = force || wanted || state.is_following(now);
            let adoptable = (!asked).then_some((state.heads_read_at, full_refresh_secs));
            let known_at = state.known_at(selected);
            let before = (state.items_by_key(), state.ended_here.clone());
            (
                before,
                state.events_etag.clone(),
                shortcut,
                adoptable,
                known_at,
            )
        };

        let ask = |host: &str, query: &str| {
            github::graphql(&gh, repo.root(), &search_path, host, query).ok()
        };
        // How one gone ended is only for its event, which some repositories raise none of now.
        let ask_ends = |host: &str, query: &str| known_at.and_then(|_| ask(host, query));
        if let Some((held, full_refresh_secs)) = adoptable
            && let Some(mut adopted) = adopt_cache(&repo, held, full_refresh_secs)
        {
            ended::settle_adopted((&prev_by_key, &ended_here), &mut adopted, ask_ends);

            return Ok(adopted);
        }

        // When the 304 shortcut is eligible, check events first so an unchanged repo skips
        // `list_issues` and `list_prs` completely. On forced or cold syncs, run `check_events`
        // in parallel with the full list fetch to avoid an extra sequential round-trip.
        let (new_etag, issues, prs) = match fetch_events_and_lists(
            &gh,
            &repo,
            &search_path,
            &EtagQuery {
                prev_by_key: &prev_by_key,
                prev_etag: prev_etag.as_deref(),
                shortcut: !force && shortcut,
            },
        ) {
            EventsAndLists::Unchanged => return Ok(SyncFetch::Unchanged),
            EventsAndLists::RateLimited => {
                return Err("GitHub API rate limit exceeded".to_owned());
            }
            EventsAndLists::Fetched { etag, issues, prs } => (etag, issues, prs),
        };
        let issues = issues.map_err(|e| error_chain(&e))?;
        let prs = prs.map_err(|e| error_chain(&e))?;

        let repo_name = repo.name();
        let memory_repo = repo.memory_name();
        let components = repo_components(&repo);
        let mem_ready = use_memory && self.memory.is_ready();

        // Pre-evaluate deterministically so on cold sync we can cap hippius-mem recalls to the
        // highest-priority items instead of spawning 50+ CLI subprocesses at once.
        // A pull request's CI excerpt is given back as the items land (`carry_sync_state`).
        let issues = issues
            .into_iter()
            .map(|issue| evaluate_issue(path, &repo_name, issue, Vec::new(), &components));
        let prs = prs
            .into_iter()
            .map(|pr| evaluate_pr(path, &repo_name, pr, Vec::new(), &components));
        let mut items: Vec<HubItem> = issues.chain(prs).collect();
        let cut = events::ListCut::of(&items);

        self.mark_blocked((&gh, &search_path), &repo, &mut items, &prev_by_key);
        let own = merging::mark_merging(&mut items, &prev_by_key, ask);
        talk::mark_talk(&mut items, &prev_by_key, known_at, &own, ask);
        let ended = ended::settle_gone((&prev_by_key, &ended_here), &mut items, &cut, ask_ends);

        // Cap recalls per sync (not only on cold sync) so large repos spread hippius-mem lookups
        // across cycles instead of spawning 100+ CLI subprocesses on the second sync.
        let recall_jobs = collect_recall_jobs(&items, &prev_by_key, use_memory, MAX_SYNC_RECALLS);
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
                // Scored again without memories too: what its reviews come to counts, and was read
                // after the item was first scored.
                let mut scored = re_score_item(item, memories, &components);
                scored.memories_checked = checked;

                scored
            })
            .collect();

        Ok(SyncFetch::Updated {
            items,
            cut,
            etag: new_etag,
            ended,
            adopted: None,
        })
    }

    /// Marks what blocks each issue of `items`, `repo`'s, with one GraphQL query through `gh`,
    /// found on `search_path` ([`blocked::mark_blocked`]): what was found of a named issue is
    /// kept for the sync interval, for every repository's fetch.
    fn mark_blocked(
        &self,
        (gh, search_path): (&Path, &std::ffi::OsStr),
        repo: &Repo,
        items: &mut [HubItem],
        prev_by_key: &HashMap<(WorkKind, u64), HubItem>,
    ) {
        let interval_secs = lock(&self.inner)
            .pace
            .map_or(DEFAULT_SYNC_INTERVAL_SECS, |pace| pace.interval_secs);
        blocked::mark_blocked(
            items,
            prev_by_key,
            blocked::Asking {
                ask: |host: &str, query: &str| {
                    github::graphql(gh, repo.root(), search_path, host, query).ok()
                },
                cache: &self.blockers,
                keep_secs: interval_secs,
                now: now_secs(),
            },
        );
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
    fn reread(&self, inner: &mut Inner) -> Reread {
        let Some(file) = self.file.as_deref() else {
            return Reread::default();
        };

        if inner.newer_file {
            return Reread::default();
        }

        let stamp = crate::repo::FileStamp::at(file);
        // Gone is no change: a list read back as empty would drop every repository.
        if stamp.is_none() || stamp == inner.seen {
            return Reread::default();
        }

        // A file written unreadable while this one runs (a hand edit gone wrong; its bytes are
        // kept aside) is no change either, as one gone is: this process still holds the list,
        // and its next save writes it whole. (At start, with no list held, such a file is read
        // as empty, as every Postil file is: `Stored::Nothing`.)
        let repos = match load_versioned::<HubFile>(file, HUB_VERSION) {
            Stored::Current(hub) => hub.repos,
            Stored::Newer => {
                inner.newer_file = true;

                return Reread::default();
            }
            Stored::Nothing => return Reread::default(),
        };
        let held: HashSet<String> = inner.repos.iter().map(|r| r.path.clone()).collect();
        let listed: HashSet<String> = repos.iter().map(|r| r.path.clone()).collect();
        let added = repos
            .iter()
            .filter(|r| !held.contains(&r.path))
            .map(|r| r.path.clone())
            .collect();

        let mut events_dropped = false;
        let mut removed_repos = Vec::new();
        for gone in held.difference(&listed) {
            if inner.events.retain_repo_removed(gone, gone) {
                events_dropped = true;
            }
            removed_repos.push(gone.clone());
        }

        let events_to_save = events_dropped
            .then(|| inner.events.snapshot())
            .flatten()
            .map(|snap| (snap, removed_repos));

        inner.repos = repos;
        inner.seen = stamp;
        inner.by_path.retain(|path, _| listed.contains(path));
        inner.repo_cache.retain(|path, _| listed.contains(path));

        // One the other window unselected is no more watched here than one unselected here
        // (`set_selected`): what changes until it is selected again is not news.
        for repo in inner.repos.iter().filter(|repo| !repo.selected) {
            inner
                .by_path
                .entry(repo.path.clone())
                .or_default()
                .unwatched = true;
        }

        Reread {
            added,
            events_to_save,
        }
    }

    fn finish_reread(&self, reread: Reread) {
        if let Some((snapshot, removed_repos)) = reread.events_to_save {
            let _writing_events = lock(&self.events_writes);
            self.save_events(Some(snapshot), &removed_repos);
        }
        self.hydrate(reread.added);
    }

    /// Picks up a change another Postil made to `hub.json` (see [`Self::reread`]): called as
    /// the scheduler looks for work and as the Hub is shown, so a repository the other window
    /// removed stops syncing here, and one it added starts. With no file lock: a save is a
    /// rename, so the file read is one save or the next, never half of one.
    fn follow_file(&self) {
        let (changed, reread) = {
            let mut inner = lock(&self.inner);
            let seen = inner.seen;
            let reread = self.reread(&mut inner);
            (inner.seen != seen, reread)
        };
        self.finish_reread(reread);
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

#[cfg(test)]
mod tests;

#[cfg(test)]
mod sync_tests;
