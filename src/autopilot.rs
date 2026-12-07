//! Proactive Hub preparation (CI failure log pre-fetch, batched native macOS notifications) and
//! the guarded multi-repo Autopilot rule engine with revision deduplication, concurrency limits,
//! provider quota gating, and a persisted audit trail (`<config dir>/autopilot-history.json`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::agents::{self, Scanner};
use crate::files::{Stored, load_versioned, save_json_relaxed};
use crate::github;
use crate::hub::{HubEvent, HubEventKind, HubItem, HubManager, Priority};
use crate::lane::{Lane, WorkKind};
use crate::settings::{AutopilotSettings, NotificationLevel};

/// 2 added [`AutopilotOutcome::DroppedPending`]: a build that knows only version 1 would fail
/// to read an entry with it, and start over with its `Launched` entries lost, launching them
/// again. Version 1 files are read as they are, being of the same shape.
const HISTORY_VERSION: u32 = 2;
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

impl AutopilotRule {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::ReviewPr => "Auto-review PR",
            Self::PlanIssue => "Auto-plan P0/P1 issue",
            Self::FixFailingCi => "Auto-fix failing CI",
            Self::ImplementEasyIssue => "Auto-implement labeled issue",
        }
    }
}

/// Recorded outcome for an Autopilot evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AutopilotOutcome {
    Launched,
    DeferredQuota,
    DeferredConcurrency,
    SkippedDuplicate,
    SkippedActivePipeline,
    SkippedIgnoredLabel,
    SkippedNotMyPr,
    /// A deferred plan let go of before it launched: its item is gone or no longer calls for
    /// it, or its repository is no longer monitored.
    DroppedPending,
    Failed,
}

impl AutopilotOutcome {
    /// Whether the plan waits in the pending queue for a slot or quota window.
    pub(crate) fn is_deferral(self) -> bool {
        matches!(self, Self::DeferredQuota | Self::DeferredConcurrency)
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

/// Reply to `GET /api/autopilot` and `POST /api/autopilot/pause`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AutopilotView {
    pub(crate) enabled: bool,
    pub(crate) paused: bool,
    pub(crate) active_count: usize,
    pub(crate) pending_count: usize,
    pub(crate) entries: Vec<AutopilotEntry>,
}

/// Deferred Autopilot plan waiting for a concurrency slot or quota window to free up.
#[derive(Debug, Clone)]
pub(crate) struct PendingAutopilot {
    pub(crate) item: HubItem,
    pub(crate) plan: AutopilotPlan,
}

/// Whether a deferred plan still applies to `now`, the Hub's current copy of its item, under
/// `settings`. Each rule goes by what planned it, not by the item's revision: a comment, a
/// label or a reaction moves the revision on, and no new event would plan the work again.
/// - A CI fix: the same commit, with checks that still fail (a rerun can pass with none).
/// - A review: the same commit, not turned back into a draft. A new commit plans its own.
/// - An issue's plan or implementation: the rule still picks the issue (its label, priority).
///
/// An item that gained a label from the ignore list is passed over, as a new event would be,
/// and so is one whose rule was turned off since.
pub(crate) fn pending_still_applies(
    pending: &PendingAutopilot,
    now: &HubItem,
    settings: &AutopilotSettings,
) -> bool {
    if ignored_label_match(now, &settings.ignore_labels).is_some() {
        return false;
    }
    let same_commit = now.head_oid.is_some() && now.head_oid == pending.item.head_oid;
    match pending.plan.rule {
        AutopilotRule::FixFailingCi => {
            settings.auto_fix_my_failing_ci
                && same_commit
                && now.checks_state.as_deref() == Some("failing")
        }
        AutopilotRule::ReviewPr => settings.auto_review_prs && same_commit && !now.is_draft,
        AutopilotRule::PlanIssue | AutopilotRule::ImplementEasyIssue => matches!(
            evaluate_issue_opened(now, settings, None),
            Some(RuleMatch::Launch(plan)) if plan.rule == pending.plan.rule
        ),
    }
}

/// Concrete pipeline launch planned by [`evaluate_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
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

#[derive(Debug)]
enum GhUserCache {
    Found(String),
    /// The lookup failed at this instant (offline, not signed in yet); retried after
    /// [`GH_USER_RETRY`].
    Unavailable(std::time::Instant),
}

/// How long a failed `gh` user lookup stands before it is tried again, so starting offline or
/// before `gh auth login` does not skip "my failing CI" until the app restarts.
const GH_USER_RETRY: std::time::Duration = std::time::Duration::from_mins(5);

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
    seq: u64,
    newer_file: bool,
    /// The login `gh` is signed in as, by host.
    gh_users: HashMap<String, GhUserCache>,
}

/// Manages Autopilot runtime pause state, deduplication ledger, and persisted audit trail.
#[derive(Clone)]
pub(crate) struct AutopilotManager {
    file: Option<PathBuf>,
    paused: Arc<AtomicBool>,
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
        let (entries, newer_file) = file.as_deref().map_or((Vec::new(), false), load_history);
        Self {
            file,
            paused: Arc::new(AtomicBool::new(false)),
            state: Arc::new(Mutex::new(HistoryState {
                entries,
                pending: Vec::new(),
                seq: 0,
                newer_file,
                gh_users: HashMap::new(),
            })),
        }
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub(crate) fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::SeqCst);
    }

    /// True if `rule` has already launched (or succeeded) for this exact `(repo, kind, number, revision)`.
    pub(crate) fn has_launched_revision(&self, item: &HubItem, rule: AutopilotRule) -> bool {
        let state = lock(&self.state);
        state.entries.iter().any(|e| {
            e.outcome == AutopilotOutcome::Launched
                && e.rule == rule
                && e.repo_path == item.repo_path
                && e.kind == item.kind
                && e.number == item.number
                && e.revision == item.revision
        })
    }

    /// Appends an entry (newest first), caps to [`MAX_HISTORY_ENTRIES`], and persists to disk.
    /// A deferral that repeats the latest entry for the same item, revision and rule is not
    /// recorded again: a plan retried on every scheduler tick would otherwise fill the capped
    /// history with copies and evict the `Launched` entries [`Self::has_launched_revision`]
    /// reads.
    pub(crate) fn record(&self, item: &HubItem, rec: AutopilotRecord) {
        let now = now_secs();
        let mut state = lock(&self.state);
        if rec.outcome.is_deferral()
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
        {
            return;
        }
        state.seq = state.seq.saturating_add(1);
        let entry = AutopilotEntry {
            id: format!("ap-{now}-{}", state.seq),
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
        state.entries.insert(0, entry);
        if state.entries.len() > MAX_HISTORY_ENTRIES {
            state.entries.truncate(MAX_HISTORY_ENTRIES);
        }
        if !state.newer_file
            && let Some(file) = &self.file
        {
            let stored = HistoryFile {
                version: HISTORY_VERSION,
                entries: state.entries.clone(),
            };
            drop(save_json_relaxed(file, &stored));
        }
    }

    /// Enqueues a deferred Autopilot plan (deduplicated by `(repo, kind, number, revision, rule)`
    /// and bounded to [`MAX_PENDING_ENTRIES`]) so it retries once a slot or quota frees up.
    pub(crate) fn enqueue_pending(&self, item: HubItem, plan: AutopilotPlan) {
        let mut state = lock(&self.state);
        let duplicate = state.pending.iter().any(|p| {
            p.plan.rule == plan.rule
                && p.item.repo_path == item.repo_path
                && p.item.kind == item.kind
                && p.item.number == item.number
                && p.item.revision == item.revision
        });
        if duplicate {
            return;
        }
        if state.pending.len() >= MAX_PENDING_ENTRIES {
            state.pending.remove(0);
        }
        state.pending.push(PendingAutopilot { item, plan });
    }

    /// Whether any deferred plan waits in the queue.
    pub(crate) fn has_pending(&self) -> bool {
        !lock(&self.state).pending.is_empty()
    }

    /// Drains all currently queued deferred plans so the caller can attempt to launch them.
    pub(crate) fn take_pending(&self) -> Vec<PendingAutopilot> {
        std::mem::take(&mut lock(&self.state).pending)
    }

    pub(crate) fn view(&self, enabled: bool, active_count: usize) -> AutopilotView {
        let state = lock(&self.state);
        AutopilotView {
            enabled,
            paused: self.is_paused(),
            active_count,
            pending_count: state.pending.len(),
            entries: state.entries.clone(),
        }
    }

    /// Returns the login `gh` is signed in as on `host` (`gh api user`), asked once a host, and
    /// again after [`GH_USER_RETRY`] if it could not be found: a GitHub Enterprise host has its
    /// own sign-in.
    pub(crate) fn cached_gh_user(
        &self,
        agents: &Scanner,
        repo_dir: &Path,
        host: &str,
    ) -> Option<String> {
        match lock(&self.state).gh_users.get(host) {
            Some(GhUserCache::Found(login)) => return Some(login.clone()),
            Some(GhUserCache::Unavailable(at)) if at.elapsed() < GH_USER_RETRY => return None,
            Some(GhUserCache::Unavailable(_)) | None => {}
        }
        let search_path = agents.wait();
        let login = agents::find_program("gh", &search_path)
            .and_then(|gh| github::current_user(&gh, repo_dir, &search_path, host));
        let cache = match &login {
            Some(name) => GhUserCache::Found(name.clone()),
            None => GhUserCache::Unavailable(std::time::Instant::now()),
        };
        lock(&self.state).gh_users.insert(host.to_owned(), cache);
        login
    }
}

/// Evaluates whether `event` on `item` matches any enabled rule in `settings`.
pub(crate) fn evaluate_event(
    event: &HubEvent,
    item: &HubItem,
    settings: &AutopilotSettings,
    current_user: Option<&str>,
) -> Option<RuleMatch> {
    if !settings.enabled {
        return None;
    }
    let ignored = ignored_label_match(item, &settings.ignore_labels);

    match event.event_kind {
        HubEventKind::PrOpened | HubEventKind::PrReadyForReview | HubEventKind::PrUpdated
            if settings.auto_review_prs && item.kind == WorkKind::PullRequest && !item.is_draft =>
        {
            if let Some(label) = ignored {
                return Some(RuleMatch::Skip {
                    rule: AutopilotRule::ReviewPr,
                    outcome: AutopilotOutcome::SkippedIgnoredLabel,
                    detail: format!("Suppressed by label `{label}`"),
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
                reason: format!("{} on PR #{}", event.summary, item.number),
            }))
        }
        HubEventKind::PrCiFailed
            if settings.auto_fix_my_failing_ci && item.kind == WorkKind::PullRequest =>
        {
            if let Some(label) = ignored {
                return Some(RuleMatch::Skip {
                    rule: AutopilotRule::FixFailingCi,
                    outcome: AutopilotOutcome::SkippedIgnoredLabel,
                    detail: format!("Suppressed by label `{label}`"),
                });
            }
            let is_mine = current_user
                .is_some_and(|me| !me.is_empty() && item.author.eq_ignore_ascii_case(me));
            if !is_mine {
                return Some(RuleMatch::Skip {
                    rule: AutopilotRule::FixFailingCi,
                    outcome: AutopilotOutcome::SkippedNotMyPr,
                    detail: format!("PR author `{}` is not current GitHub user", item.author),
                });
            }
            Some(RuleMatch::Launch(AutopilotPlan {
                rule: AutopilotRule::FixFailingCi,
                lane: Lane::Middle,
                writable_pr: true,
                human_gate: false,
                reason: format!("CI failed on your PR #{}", item.number),
            }))
        }
        HubEventKind::IssueOpened if item.kind == WorkKind::Issue => {
            evaluate_issue_opened(item, settings, ignored)
        }
        _ => None,
    }
}

fn evaluate_issue_opened(
    item: &HubItem,
    settings: &AutopilotSettings,
    ignored: Option<String>,
) -> Option<RuleMatch> {
    if let Some(target_label) = settings
        .auto_implement_label
        .as_deref()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        && item
            .labels
            .iter()
            .any(|l| l.eq_ignore_ascii_case(target_label))
        && item.recommended_lane == Lane::Easy
    {
        if let Some(label) = ignored {
            return Some(RuleMatch::Skip {
                rule: AutopilotRule::ImplementEasyIssue,
                outcome: AutopilotOutcome::SkippedIgnoredLabel,
                detail: format!("Suppressed by label `{label}`"),
            });
        }
        return Some(RuleMatch::Launch(AutopilotPlan {
            rule: AutopilotRule::ImplementEasyIssue,
            lane: Lane::Easy,
            writable_pr: false,
            human_gate: false,
            reason: format!("Easy issue #{} carries `{target_label}`", item.number),
        }));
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
                "New {:?} issue #{} — planning up to Human Plan Gate",
                item.priority, item.number
            ),
        }));
    }

    None
}

fn ignored_label_match(item: &HubItem, ignore_labels: &[String]) -> Option<String> {
    let ignore: HashSet<String> = ignore_labels
        .iter()
        .map(|l| l.trim().to_ascii_lowercase())
        .filter(|l| !l.is_empty())
        .collect();
    item.labels
        .iter()
        .find(|label| ignore.contains(&label.trim().to_ascii_lowercase()))
        .cloned()
}

/// Synchronously fetches and caches the failed GitHub Actions log tail for `item` if one is not
/// already cached. Used right before launching a `FixFailingCi` autopilot pipeline so the fix
/// agent always receives the failure excerpt on the first `PrCiFailed` transition.
pub(crate) fn fetch_ci_failure_excerpt_sync(
    agents: &Scanner,
    hub: &HubManager,
    item: &HubItem,
) -> Option<String> {
    if let Some(existing) = &item.ci_failure_excerpt {
        return Some(existing.clone());
    }
    if let Some(cached) = hub
        .find_item(&item.repo_path, item.kind, item.number)
        .filter(|i| i.head_oid == item.head_oid)
        .and_then(|i| i.ci_failure_excerpt)
    {
        return Some(cached);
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
    /// that is still at the same head. `None` when `gh` fails or the log has no lines.
    fn fetch_and_cache(
        &self,
        gh: &Path,
        search_path: &std::ffi::OsStr,
        hub: &HubManager,
    ) -> Option<String> {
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
    let start = joined.ceil_char_boundary(joined.len() - MAX_CI_EXCERPT_BYTES);
    format!("…\n{}", &joined[start..])
}

/// Sends a single batched native macOS desktop notification for `events` matching `level`.
pub(crate) fn notify_events(events: &[HubEvent], level: NotificationLevel) {
    if let Some((title, body)) = notification_for(events, level) {
        send_native_notification(&title, &body);
    }
}

/// The title and body of the one notification `events` make at `level`, if any: the first
/// matching event's words, and a count in the title when more than one matches.
fn notification_for(events: &[HubEvent], level: NotificationLevel) -> Option<(String, String)> {
    if level == NotificationLevel::Off || events.is_empty() {
        return None;
    }
    let matching: Vec<&HubEvent> = events
        .iter()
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
    let escape = |s: &str| {
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace(['\n', '\r'], " ")
    };
    let script = format!(
        "display notification \"{}\" with title \"{}\"",
        escape(body),
        escape(title)
    );
    drop(
        std::thread::Builder::new()
            .name("postil-notify".to_owned())
            .spawn(move || {
                drop(
                    std::process::Command::new("/usr/bin/osascript")
                        .args(["-e", &script])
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

fn load_history(file: &Path) -> (Vec<AutopilotEntry>, bool) {
    let stored = match load_versioned::<HistoryFile>(file, HISTORY_VERSION) {
        // Older: version 1, every entry of which version 2 reads. A version 2 file that does
        // not parse reads as newer than 1 there: it is nothing, to be written over, as before.
        Stored::Nothing => match load_versioned::<HistoryFile>(file, 1) {
            Stored::Newer => Stored::Nothing,
            stored => stored,
        },
        stored => stored,
    };
    match stored {
        Stored::Current(mut stored) => {
            if stored.entries.len() > MAX_HISTORY_ENTRIES {
                stored.entries.truncate(MAX_HISTORY_ENTRIES);
            }
            (stored.entries, false)
        }
        Stored::Newer => (Vec::new(), true),
        Stored::Nothing => (Vec::new(), false),
    }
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
    use crate::github::{GhIssue, GhPr};
    use crate::hub::{evaluate_issue, evaluate_pr};

    fn sample_event(item: &HubItem, event_kind: HubEventKind) -> HubEvent {
        HubEvent {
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
            summary: event_kind.summary().to_owned(),
            read: false,
        }
    }

    fn sample_pr(author: &str, labels: &[&str], is_draft: bool) -> HubItem {
        evaluate_pr(
            "/tmp/repo",
            "postil",
            GhPr {
                number: 42,
                title: "Fix worker".to_owned(),
                body: String::new(),
                url: "https://github.com/org/repo/pull/42".to_owned(),
                labels: labels.iter().map(|s| (*s).to_owned()).collect(),
                assignees: Vec::new(),
                author: author.to_owned(),
                head_ref: "fix/worker".to_owned(),
                head_oid: "sha1".to_owned(),
                base_ref: "main".to_owned(),
                is_draft,
                mergeable: "MERGEABLE".to_owned(),
                review_decision: String::new(),
                checks_state: "failing".to_owned(),
                checks: Vec::new(),
                additions: 50,
                deletions: 10,
                changed_files: 3,
                created_at: "t1".to_owned(),
                updated_at: "t1".to_owned(),
            },
            Vec::new(),
            &[],
        )
    }

    fn sample_issue(title: &str, labels: &[&str]) -> HubItem {
        evaluate_issue(
            "/tmp/repo",
            "postil",
            GhIssue {
                number: 7,
                title: title.to_owned(),
                body: String::new(),
                url: "https://github.com/org/repo/issues/7".to_owned(),
                labels: labels.iter().map(|s| (*s).to_owned()).collect(),
                assignees: Vec::new(),
                author: "alice".to_owned(),
                created_at: "t1".to_owned(),
                updated_at: "t1".to_owned(),
                comments_count: 0,
            },
            Vec::new(),
            &[],
        )
    }

    #[test]
    fn auto_review_pr_skips_drafts_and_ignored_labels() {
        let settings = AutopilotSettings {
            enabled: true,
            auto_review_prs: true,
            ..Default::default()
        };

        let draft = sample_pr("bob", &[], true);
        assert!(
            evaluate_event(
                &sample_event(&draft, HubEventKind::PrOpened),
                &draft,
                &settings,
                None
            )
            .is_none()
        );

        let wip = sample_pr("bob", &["WIP"], false);
        assert!(matches!(
            evaluate_event(
                &sample_event(&wip, HubEventKind::PrOpened),
                &wip,
                &settings,
                None
            ),
            Some(RuleMatch::Skip {
                outcome: AutopilotOutcome::SkippedIgnoredLabel,
                ..
            })
        ));

        let ready = sample_pr("bob", &[], false);
        assert!(matches!(
            evaluate_event(
                &sample_event(&ready, HubEventKind::PrReadyForReview),
                &ready,
                &settings,
                None
            ),
            Some(RuleMatch::Launch(AutopilotPlan {
                rule: AutopilotRule::ReviewPr,
                writable_pr: false,
                ..
            }))
        ));
    }

    #[test]
    fn auto_fix_ci_only_triggers_for_current_user() {
        let settings = AutopilotSettings {
            enabled: true,
            auto_fix_my_failing_ci: true,
            ..Default::default()
        };

        let pr = sample_pr("georgios", &[], false);
        let ev = sample_event(&pr, HubEventKind::PrCiFailed);

        assert!(matches!(
            evaluate_event(&ev, &pr, &settings, Some("other")),
            Some(RuleMatch::Skip {
                outcome: AutopilotOutcome::SkippedNotMyPr,
                ..
            })
        ));
        assert!(matches!(
            evaluate_event(&ev, &pr, &settings, Some("Georgios")),
            Some(RuleMatch::Launch(AutopilotPlan {
                rule: AutopilotRule::FixFailingCi,
                writable_pr: true,
                ..
            }))
        ));
    }

    #[test]
    fn auto_plan_p0_issue_and_auto_implement_easy_labeled_issue() {
        let settings = AutopilotSettings {
            enabled: true,
            auto_plan_high_priority_issues: true,
            auto_implement_label: Some("postil:auto".to_owned()),
            ..Default::default()
        };

        let critical = sample_issue("Crash on empty workspace", &["bug", "critical"]);
        assert!(matches!(
            evaluate_event(
                &sample_event(&critical, HubEventKind::IssueOpened),
                &critical,
                &settings,
                None
            ),
            Some(RuleMatch::Launch(AutopilotPlan {
                rule: AutopilotRule::PlanIssue,
                lane: Lane::Hard,
                human_gate: true,
                ..
            }))
        ));

        let easy = sample_issue("Fix typo in tooltip", &["typo", "postil:auto"]);
        assert!(matches!(
            evaluate_event(
                &sample_event(&easy, HubEventKind::IssueOpened),
                &easy,
                &settings,
                None
            ),
            Some(RuleMatch::Launch(AutopilotPlan {
                rule: AutopilotRule::ImplementEasyIssue,
                lane: Lane::Easy,
                ..
            }))
        ));
    }

    fn launched(mgr: &AutopilotManager, item: &HubItem, outcome: AutopilotOutcome) {
        mgr.record(
            item,
            AutopilotRecord {
                rule: AutopilotRule::ReviewPr,
                outcome,
                detail: String::new(),
                pipeline_id: None,
            },
        );
    }

    #[test]
    fn a_ci_excerpt_keeps_the_last_lines_and_bytes_on_a_character_boundary() {
        let raw = (1..=60).fold(String::new(), |mut raw, n| {
            raw.push_str(&format!("line {n}\n\n"));
            raw
        });
        let excerpt = compact_ci_excerpt(&raw);
        assert!(excerpt.starts_with("line 21\n"), "{excerpt}");
        assert!(excerpt.ends_with("line 60"), "{excerpt}");
        assert_eq!(
            excerpt.lines().count(),
            MAX_CI_EXCERPT_LINES,
            "no blank lines"
        );

        let wide = "é".repeat(MAX_CI_EXCERPT_BYTES);
        let cut = compact_ci_excerpt(&wide);
        assert!(cut.starts_with("…\n"), "{cut}");
        assert!(cut.len() <= MAX_CI_EXCERPT_BYTES + "…\n".len() + 1);
        assert!(cut[4..].chars().all(|c| c == 'é'));
        assert_eq!(compact_ci_excerpt("\n  \n"), "");
    }

    #[test]
    fn notifications_follow_the_level_and_batch_into_one() {
        let pr = sample_pr("bob", &[], false);
        let failed = sample_event(&pr, HubEventKind::PrCiFailed);
        let updated = sample_event(&pr, HubEventKind::PrUpdated);
        assert_eq!(
            notification_for(std::slice::from_ref(&failed), NotificationLevel::Off),
            None
        );
        assert_eq!(notification_for(&[], NotificationLevel::All), None);
        assert_eq!(
            notification_for(
                std::slice::from_ref(&updated),
                NotificationLevel::HighSignal
            ),
            None,
            "an update is not high signal"
        );
        let (title, body) = notification_for(
            &[updated.clone(), failed.clone()],
            NotificationLevel::HighSignal,
        )
        .unwrap();
        assert_eq!(title, "Postil · postil");
        assert!(body.contains("#42 Fix worker"), "{body}");
        let (title, _) = notification_for(&[updated, failed], NotificationLevel::All).unwrap();
        assert_eq!(title, "Postil · 2 updates");
    }

    #[test]
    fn the_history_is_kept_on_disk_capped_and_never_written_over_a_newer_file() {
        let dir = crate::testing::TempDir::new("autopilot-history");
        let file = dir.path().join("autopilot.json");
        let mgr = AutopilotManager::new(Some(file.clone()));
        let pr = sample_pr("bob", &[], false);
        launched(&mgr, &pr, AutopilotOutcome::Launched);
        let again = AutopilotManager::new(Some(file.clone()));
        assert!(again.has_launched_revision(&pr, AutopilotRule::ReviewPr));

        // A repeated deferral is recorded once; the history keeps the newest entries only.
        launched(&mgr, &pr, AutopilotOutcome::DeferredConcurrency);
        launched(&mgr, &pr, AutopilotOutcome::DeferredConcurrency);
        assert_eq!(mgr.view(true, 0).entries.len(), 2);
        let mut other = pr.clone();
        for revision in 0..MAX_HISTORY_ENTRIES + 5 {
            other.revision = format!("r{revision}");
            launched(&mgr, &other, AutopilotOutcome::Launched);
        }
        let reread = AutopilotManager::new(Some(file.clone()));
        assert_eq!(reread.view(true, 0).entries.len(), MAX_HISTORY_ENTRIES);

        // A version 1 file is read as it is, and written back as version 2.
        let entry = serde_json::to_string(&reread.view(true, 0).entries[0]).unwrap();
        std::fs::write(&file, format!("{{\"version\": 1, \"entries\": [{entry}]}}")).unwrap();
        let migrated = AutopilotManager::new(Some(file.clone()));
        assert_eq!(migrated.view(true, 0).entries.len(), 1);
        launched(&migrated, &pr, AutopilotOutcome::DroppedPending);
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(written["version"], HISTORY_VERSION);
        assert_eq!(written["entries"].as_array().unwrap().len(), 2);

        // A version 2 file that does not parse is no history, written over by the next save:
        // not one from a newer Postil, which would be left alone for good.
        std::fs::write(
            &file,
            format!("{{\"version\": {HISTORY_VERSION}, \"entries\": 7}}"),
        )
        .unwrap();
        let spoiled = AutopilotManager::new(Some(file.clone()));
        assert_eq!(spoiled.view(true, 0).entries.len(), 0);
        launched(&spoiled, &pr, AutopilotOutcome::Launched);
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(written["entries"].as_array().unwrap().len(), 1);

        // A file from a newer Postil is read as no history and left as it is.
        let newer = format!("{{\"version\": {}, \"entries\": []}}", HISTORY_VERSION + 1);
        std::fs::write(&file, &newer).unwrap();
        let guarded = AutopilotManager::new(Some(file.clone()));
        assert_eq!(guarded.view(true, 0).entries.len(), 0);
        launched(&guarded, &pr, AutopilotOutcome::Launched);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), newer);
    }

    #[test]
    fn the_gh_user_is_asked_once_and_a_failure_is_retried_later() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = crate::testing::TempDir::new("autopilot-gh-user");
        let gh = dir.path().join("gh");
        let calls = dir.path().join("calls");
        std::fs::write(
            &gh,
            format!(
                "#!/bin/sh\necho x >> '{}'\n[ -f '{}/out' ] || exit 1\necho octocat\n",
                calls.display(),
                dir.path().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.path().as_os_str().to_owned();
        let agents = crate::agents::Scanner::new(move || path.clone());
        let mgr = AutopilotManager::new(None);
        let count = || {
            std::fs::read_to_string(&calls)
                .unwrap_or_default()
                .lines()
                .count()
        };

        assert_eq!(
            mgr.cached_gh_user(&agents, dir.path(), "github.com"),
            None,
            "signed out"
        );
        assert_eq!(mgr.cached_gh_user(&agents, dir.path(), "github.com"), None);
        assert_eq!(count(), 1, "a failure stands for a while");

        std::fs::write(dir.path().join("out"), "").unwrap();
        lock(&mgr.state).gh_users.insert(
            "github.com".to_owned(),
            GhUserCache::Unavailable(
                std::time::Instant::now()
                    .checked_sub(GH_USER_RETRY)
                    .unwrap(),
            ),
        );
        assert_eq!(
            mgr.cached_gh_user(&agents, dir.path(), "github.com")
                .as_deref(),
            Some("octocat")
        );
        assert_eq!(
            mgr.cached_gh_user(&agents, dir.path(), "github.com")
                .as_deref(),
            Some("octocat")
        );
        assert_eq!(count(), 2, "a name found is kept");
    }

    #[test]
    fn deduplication_ledger_blocks_repeat_launch_for_same_revision() {
        let mgr = AutopilotManager::new(None);
        let pr = sample_pr("bob", &[], false);
        assert!(!mgr.has_launched_revision(&pr, AutopilotRule::ReviewPr));
        mgr.record(
            &pr,
            AutopilotRecord {
                rule: AutopilotRule::ReviewPr,
                outcome: AutopilotOutcome::Launched,
                detail: "started".to_owned(),
                pipeline_id: Some("R1".to_owned()),
            },
        );
        assert!(mgr.has_launched_revision(&pr, AutopilotRule::ReviewPr));
        assert!(!mgr.has_launched_revision(&pr, AutopilotRule::FixFailingCi));
    }

    fn plan(rule: AutopilotRule) -> AutopilotPlan {
        AutopilotPlan {
            rule,
            lane: Lane::Easy,
            writable_pr: false,
            human_gate: false,
            reason: String::new(),
        }
    }

    #[test]
    fn a_deferred_plan_applies_while_what_planned_it_stands() {
        let settings = AutopilotSettings {
            enabled: true,
            auto_review_prs: true,
            auto_fix_my_failing_ci: true,
            auto_plan_high_priority_issues: true,
            auto_implement_label: Some("postil:auto".to_owned()),
            ignore_labels: vec!["wontfix".to_owned()],
            ..Default::default()
        };
        let applies = |pending: &PendingAutopilot, now: &HubItem| {
            pending_still_applies(pending, now, &settings)
        };
        let mut pr = sample_pr("alice", &[], false);
        pr.checks_state = Some("failing".to_owned());
        pr.head_oid = Some("abc".to_owned());
        let pending = |item: &HubItem, rule| PendingAutopilot {
            item: item.clone(),
            plan: plan(rule),
        };
        let review = pending(&pr, AutopilotRule::ReviewPr);
        let fix = pending(&pr, AutopilotRule::FixFailingCi);
        assert!(applies(&review, &pr));
        assert!(applies(&fix, &pr));

        let mut passing = pr.clone();
        passing.checks_state = Some("passing".to_owned());
        assert!(applies(&review, &passing), "a review still applies");
        assert!(!applies(&fix, &passing), "a rerun passed");
        // A comment moves the revision on, not the commit: no new event would plan either.
        let mut commented = pr.clone();
        commented.revision = format!("{}-new", pr.revision);
        assert!(applies(&review, &commented));
        assert!(applies(&fix, &commented));
        let mut pushed = commented.clone();
        pushed.head_oid = Some("def".to_owned());
        assert!(!applies(&review, &pushed), "the new commit plans its own");
        assert!(!applies(&fix, &pushed), "its own failure comes");
        let mut unknown = pr.clone();
        unknown.head_oid = None;
        assert!(!applies(&review, &unknown));
        assert!(!applies(&fix, &unknown));
        let mut drafted = pr.clone();
        drafted.is_draft = true;
        assert!(!applies(&review, &drafted));
        let mut ignored = commented.clone();
        ignored.labels.push("wontfix".to_owned());
        assert!(!applies(&review, &ignored));
        assert!(!applies(&fix, &ignored));

        // An issue's plan stands while the rule still picks the issue, whatever else changed.
        let easy = sample_issue("Fix typo in tooltip", &["typo", "postil:auto"]);
        let implement = pending(&easy, AutopilotRule::ImplementEasyIssue);
        let mut edited = easy.clone();
        edited.revision = format!("{}-new", easy.revision);
        assert!(applies(&implement, &edited));
        let mut unlabeled = edited.clone();
        unlabeled.labels.retain(|label| label != "postil:auto");
        assert!(!applies(&implement, &unlabeled));
        let critical = sample_issue("Crash on empty workspace", &["bug", "critical"]);
        let plan_it = pending(&critical, AutopilotRule::PlanIssue);
        assert!(applies(&plan_it, &critical));
        assert!(!applies(&plan_it, &easy), "the rule no longer picks it");
        let mut ignored = critical.clone();
        ignored.labels.push("wontfix".to_owned());
        assert!(!applies(&plan_it, &ignored));

        // A rule turned off since drops what it queued.
        let off = AutopilotSettings {
            auto_review_prs: false,
            auto_fix_my_failing_ci: false,
            auto_plan_high_priority_issues: false,
            auto_implement_label: None,
            ..settings.clone()
        };
        for (pending, now) in [
            (&review, &pr),
            (&fix, &pr),
            (&implement, &easy),
            (&plan_it, &critical),
        ] {
            assert!(pending_still_applies(pending, now, &settings));
            assert!(
                !pending_still_applies(pending, now, &off),
                "{:?}",
                pending.plan.rule
            );
        }
    }

    #[test]
    fn only_quota_and_concurrency_defer_a_plan() {
        assert!(AutopilotOutcome::DeferredQuota.is_deferral());
        assert!(AutopilotOutcome::DeferredConcurrency.is_deferral());
        for outcome in [
            AutopilotOutcome::Launched,
            AutopilotOutcome::Failed,
            AutopilotOutcome::SkippedIgnoredLabel,
        ] {
            assert!(!outcome.is_deferral(), "{outcome:?}");
        }
    }

    #[test]
    fn a_repeated_deferral_is_recorded_once_per_item_revision_and_rule() {
        let mgr = AutopilotManager::new(None);
        let pr = sample_pr("alice", &[], false);
        let defer = |item: &HubItem, rule| {
            mgr.record(
                item,
                AutopilotRecord {
                    rule,
                    outcome: AutopilotOutcome::DeferredQuota,
                    detail: String::new(),
                    pipeline_id: None,
                },
            );
        };
        let count = || mgr.view(true, 0).entries.len();

        defer(&pr, AutopilotRule::ReviewPr);
        defer(&pr, AutopilotRule::ReviewPr);
        assert_eq!(count(), 1, "the same deferral again");

        // Each differing part makes it another item's or another rule's deferral.
        defer(&pr, AutopilotRule::FixFailingCi);
        assert_eq!(count(), 2);
        let mut other = pr.clone();
        other.number += 1;
        defer(&other, AutopilotRule::ReviewPr);
        assert_eq!(count(), 3);
        let mut elsewhere = pr.clone();
        elsewhere.repo_path = "/tmp/other".to_owned();
        defer(&elsewhere, AutopilotRule::ReviewPr);
        assert_eq!(count(), 4);
        let mut pushed = pr.clone();
        pushed.revision = format!("{}-new", pr.revision);
        defer(&pushed, AutopilotRule::ReviewPr);
        assert_eq!(count(), 5);
        let mut issue = pr.clone();
        issue.kind = WorkKind::Issue;
        defer(&issue, AutopilotRule::ReviewPr);
        assert_eq!(count(), 6);

        // After another outcome for the same plan, the deferral is news again.
        launched(&mgr, &pr, AutopilotOutcome::Failed);
        defer(&pr, AutopilotRule::ReviewPr);
        assert_eq!(count(), 8);
    }

    #[test]
    fn the_pending_queue_says_whether_anything_waits_until_it_is_taken() {
        let mgr = AutopilotManager::new(None);
        assert!(!mgr.has_pending());
        mgr.enqueue_pending(
            sample_pr("alice", &[], false),
            plan(AutopilotRule::ReviewPr),
        );
        assert!(mgr.has_pending());
        assert_eq!(mgr.take_pending().len(), 1);
        assert!(!mgr.has_pending());
    }
}
