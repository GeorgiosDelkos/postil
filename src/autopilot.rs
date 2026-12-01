//! Proactive Hub preparation (CI failure log pre-fetch, batched native macOS notifications) and
//! the guarded multi-repo Autopilot rule engine with revision deduplication, concurrency limits,
//! provider quota gating, and a persisted audit trail (`<config dir>/autopilot-history.json`).

use std::collections::HashSet;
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

const HISTORY_VERSION: u32 = 1;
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
    Failed,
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

#[derive(Debug, Default)]
enum GhUserCache {
    #[default]
    Unchecked,
    Found(String),
    Unavailable,
}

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
    gh_user: GhUserCache,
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
                gh_user: GhUserCache::Unchecked,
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
    pub(crate) fn record(&self, item: &HubItem, rec: AutopilotRecord) {
        let now = now_secs();
        let mut state = lock(&self.state);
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

    /// Returns the cached authenticated `gh` username, querying `gh api user --jq .login` at most once.
    pub(crate) fn cached_gh_user(&self, agents: &Scanner, repo_dir: &Path) -> Option<String> {
        match &lock(&self.state).gh_user {
            GhUserCache::Found(login) => return Some(login.clone()),
            GhUserCache::Unavailable => return None,
            GhUserCache::Unchecked => {}
        }
        let search_path = agents.wait();
        let login = agents::find_program("gh", &search_path)
            .and_then(|gh| github::current_user(&gh, repo_dir, &search_path));
        lock(&self.state).gh_user = match &login {
            Some(name) => GhUserCache::Found(name.clone()),
            None => GhUserCache::Unavailable,
        };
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
    let head_oid = item.head_oid.as_deref()?;
    let run_id = item
        .checks
        .iter()
        .filter(|c| c.is_failing())
        .find_map(|c| github::extract_actions_run_id(&c.details_url))?;
    let search_path = agents.wait();
    let gh = agents::find_program("gh", &search_path)?;
    let raw =
        github::run_failed_log(&gh, Path::new(&item.repo_path), &search_path, &run_id).ok()?;
    let excerpt = compact_ci_excerpt(&raw);
    if excerpt.is_empty() {
        return None;
    }
    hub.set_ci_failure_excerpt(&item.repo_path, item.number, head_oid, excerpt.clone());
    Some(excerpt)
}

/// Spawns a background worker to pre-fetch the failed GitHub Actions log tail for any newly
/// failing PR that doesn't already have a cached excerpt for its current `head_oid`.
pub(crate) fn prefetch_ci_failures(
    agents: Scanner,
    hub: HubManager,
    events: &[HubEvent],
    items: &[HubItem],
) {
    let targets: Vec<(String, u64, String, String)> = events
        .iter()
        .filter(|ev| ev.event_kind == HubEventKind::PrCiFailed)
        .filter_map(|ev| {
            let item = items
                .iter()
                .find(|i| i.kind == WorkKind::PullRequest && i.number == ev.number)?;
            if item.ci_failure_excerpt.is_some() {
                return None;
            }
            let head_oid = item.head_oid.as_deref()?.to_owned();
            let run_id = item
                .checks
                .iter()
                .filter(|c| c.is_failing())
                .find_map(|c| github::extract_actions_run_id(&c.details_url))?;
            Some((item.repo_path.clone(), item.number, head_oid, run_id))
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
                for (repo_path, number, head_oid, run_id) in targets {
                    if let Ok(raw) =
                        github::run_failed_log(&gh, Path::new(&repo_path), &search_path, &run_id)
                    {
                        let excerpt = compact_ci_excerpt(&raw);
                        if !excerpt.is_empty() {
                            hub.set_ci_failure_excerpt(&repo_path, number, &head_oid, excerpt);
                        }
                    }
                }
            }),
    );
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
    if level == NotificationLevel::Off || events.is_empty() {
        return;
    }
    let matching: Vec<&HubEvent> = events
        .iter()
        .filter(|ev| match level {
            NotificationLevel::Off => false,
            NotificationLevel::HighSignal => ev.event_kind.is_high_signal(ev.priority),
            NotificationLevel::All => true,
        })
        .collect();
    if matching.is_empty() {
        return;
    }
    let first = matching[0];
    let title = if matching.len() == 1 {
        format!("Postil · {}", first.repo_name)
    } else {
        format!("Postil · {} updates", matching.len())
    };
    let body = format!("{} (#{} {})", first.summary, first.number, first.title);
    send_native_notification(&title, &body);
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
    match load_versioned::<HistoryFile>(file, HISTORY_VERSION) {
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
}
