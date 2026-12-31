//! The lane pipeline working on each Hub item, summed up for the page.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::hub::HubItem;
use crate::lane::{DecisionRequest, Lane, StageKind, WorkKind};
use crate::repo::{FileStamp, Repo};
use crate::run::pipeline::{
    self, AutopilotEnd, PipelineRun, PipelineStatus, PrSubmitted, StageStatus,
};
use crate::sync::lock;

/// Compact per-stage snapshot surfaced in the Hub for an active or recent pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubPipelineStageSummary {
    /// Its role, which the page reads to tell plan, build and review stages apart: labels
    /// change as lanes are reworded.
    pub(crate) kind: StageKind,
    pub(crate) label: String,
    pub(crate) agent: String,
    #[serde(default)]
    pub(crate) model: Option<String>,
    pub(crate) status: StageStatus,
    #[serde(default)]
    pub(crate) run_id: Option<String>,
    /// As in [`pipeline::PipelineStageRecord`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) started_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ended_at: Option<u64>,
    /// Why it failed, as [`pipeline::PipelineStageRecord`] says: another repository's item
    /// shows it where it lands, not a bare "Failed" (issue #380).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

/// Compact summary of the PR attached to a pipeline's thread, if one has been opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubPipelinePrSummary {
    pub(crate) url: String,
    pub(crate) state: crate::thread::PullState,
    #[serde(default)]
    pub(crate) is_draft: Option<bool>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) has_unpushed_commits: bool,
    /// Its thread's commits not pushed were made on a head the pull request moved on from.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) out_of_date: bool,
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
    /// The review posted from it, as the open repository's page reads it: what it said decides
    /// whether its findings are still to be addressed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pr_review_submitted: Option<PrSubmitted>,
    /// How many findings its reviews left, which the page reads in full when it shows them:
    /// without it a review of another repository would read as clean.
    #[serde(default)]
    pub(crate) findings_count: usize,
    /// How many earlier runs it holds, a follow-up that could write among them: the page reads the
    /// work of a repository that is not open again when one more ended.
    #[serde(default)]
    pub(crate) history_count: usize,
    /// What it asks the engineer to decide, while it waits for that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) decision: Option<DecisionRequest>,
    #[serde(default)]
    pub(crate) writable_pr: bool,
    /// The head of the pull request it was started on, which a review read; `None` for an
    /// issue's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) head_oid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) thread_state: Option<crate::thread::State>,
    /// Another live Postil process runs it: nothing in this one hears of its changes, so the
    /// page reads the Hub again on a timer while it shows one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) runs_elsewhere: bool,
    /// A run of its thread waits for the engineer's answer, in this process: the Hub shows
    /// the item as theirs in any watched repository, not only the open one, whose page reads
    /// its runs (issue #270).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) waiting: Option<HubPipelineWaiting>,
    /// Why Autopilot stopped to ask the engineer before it sent the work to GitHub, if it did
    /// ([`AutopilotEnd::Asks`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) autopilot_asks: Option<String>,
}

/// The request a run of a pipeline's thread waits on the engineer for
/// (`RunState::open_request` in `run/log.rs`), with what the page says of the run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubPipelineWaiting {
    pub(crate) run_id: String,
    pub(crate) kind: crate::run::RequestKind,
    /// The tool call it asks for, or the question's words.
    pub(crate) title: String,
    pub(crate) agent: String,
    pub(crate) started_at: u64,
}

/// Ownership of a [`PipelineBrief`] relative to the current process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PipelineOwner {
    /// Owned by this process (`owner_pid == Some(current_pid)`).
    Here,
    /// Actively running in another live process.
    RunningElsewhere,
    /// Idle or not owned by a live process.
    None,
}

/// Lightweight projection of a [`PipelineRun`] containing only the metadata needed by Hub
/// summaries, avoiding deep clones of plans, findings, diffs, and bodies.
#[derive(Debug, Clone)]
pub(crate) struct PipelineBrief {
    id: String,
    lane: Lane,
    status: PipelineStatus,
    current_stage: usize,
    stages: Vec<HubPipelineStageSummary>,
    active_run_id: Option<String>,
    created_at: u64,
    pr_review_submitted: Option<PrSubmitted>,
    findings_count: usize,
    history_count: usize,
    decision: Option<DecisionRequest>,
    writable_pr: bool,
    head_oid: Option<String>,
    owner: PipelineOwner,
    waiting: Option<HubPipelineWaiting>,
    autopilot_asks: Option<String>,
}

impl PipelineBrief {
    fn from_run(p: &PipelineRun) -> Self {
        let active_run_id = p
            .stages
            .get(p.current_stage)
            .and_then(|s| s.run_id.clone())
            .or_else(|| p.stages.iter().rev().find_map(|s| s.run_id.clone()))
            .or_else(|| Some(p.id.clone()));
        let owner = if p.owner_pid == Some(std::process::id()) {
            PipelineOwner::Here
        } else if p.runs_elsewhere() {
            // One whose owner died reads as stopped by now (`pipeline::read_pipelines_summary`).
            PipelineOwner::RunningElsewhere
        } else {
            PipelineOwner::None
        };
        Self {
            id: p.id.clone(),
            lane: p.lane,
            status: p.status,
            current_stage: p.current_stage,
            stages: p
                .stages
                .iter()
                .map(|s| HubPipelineStageSummary {
                    kind: s.kind,
                    label: s.label.clone(),
                    agent: s.agent.clone(),
                    model: s.model.clone(),
                    status: s.status,
                    run_id: s.run_id.clone(),
                    started_at: s.started_at,
                    ended_at: s.ended_at,
                    error: s.error.clone(),
                })
                .collect(),
            active_run_id,
            created_at: p.created_at,
            pr_review_submitted: p.pr_review_submitted.clone(),
            autopilot_asks: match &p.autopilot_end {
                Some(AutopilotEnd::Asks { why }) => Some(why.clone()),
                _ => None,
            },
            findings_count: p.findings.len(),
            history_count: p.history_run_ids.len(),
            decision: p
                .decision
                .clone()
                .filter(|_| p.status == PipelineStatus::NeedsDecision),
            writable_pr: p.writable_pr,
            head_oid: p.head_oid.clone(),
            owner,
            waiting: None,
        }
    }

    /// Marks the pipeline as waiting for the engineer when `by_thread`, keyed by thread id,
    /// holds a request of a run of its thread.
    pub(crate) fn wait_from(&mut self, by_thread: &HashMap<String, HubPipelineWaiting>) {
        self.waiting = by_thread.get(&self.id).cloned();
    }
}

/// Projects the best (active, else newest) pipeline per `(WorkKind, u64)` without deep-cloning
/// full [`PipelineRun`] bodies, plans, or diffs.
pub(crate) fn index_best_pipeline_briefs<'a>(
    pipelines: impl IntoIterator<Item = &'a PipelineRun>,
) -> HashMap<(WorkKind, u64), PipelineBrief> {
    let mut best: HashMap<(WorkKind, u64), &'a PipelineRun> = HashMap::new();
    for p in pipelines {
        let key = (p.kind, p.number);
        let replace = best
            .get(&key)
            .is_none_or(|cur| pipeline_rank(p) > pipeline_rank(cur));
        if replace {
            best.insert(key, p);
        }
    }
    best.into_iter()
        .map(|(key, p)| (key, PipelineBrief::from_run(p)))
        .collect()
}

#[derive(Clone)]
struct ThreadBrief {
    state: crate::thread::State,
    tip: String,
    pull_request: Option<crate::thread::PullRequest>,
}

impl ThreadBrief {
    /// Its pull request as the Hub shows it, `head` being GitHub's head of it and
    /// `head_as_of` since when that is known (as [`summarize_pipeline`] takes them).
    fn pr_summary(
        &self,
        head: Option<&str>,
        head_as_of: Option<u64>,
    ) -> Option<HubPipelinePrSummary> {
        let pr = self.pull_request.as_ref()?;
        // Discarded, its commits are gone: none is left to push.
        let unpushed = if self.state == crate::thread::State::Discarded {
            crate::thread::Unpushed::Nothing
        } else {
            crate::thread::unpushed(pr, &self.tip, head, head_as_of)
        };
        Some(HubPipelinePrSummary {
            url: pr.url.clone(),
            state: pr.state,
            is_draft: pr.is_draft,
            has_unpushed_commits: unpushed == crate::thread::Unpushed::ToPush,
            out_of_date: unpushed == crate::thread::Unpushed::OutOfDate,
        })
    }
}

/// What was last read of each file, by its path, given back while the file's stamp is the same:
/// of [`MAX_FILES_READ`] files at most.
struct FilesRead<T> {
    by_path: OnceLock<Mutex<HashMap<PathBuf, FileRead<T>>>>,
}

struct FileRead<T> {
    stamp: FileStamp,
    /// When it was last asked for, as [`next_cache_tick`] counts.
    used: u64,
    value: Arc<T>,
}

const MAX_FILES_READ: usize = 64;

/// The pipeline the Hub shows for each issue or pull request, by `pipelines.json`.
static PIPELINES_READ: FilesRead<BestBriefsMap> = FilesRead::new();

/// The threads, by id, of each `threads.json`.
static THREADS_READ: FilesRead<HashMap<String, ThreadBrief>> = FilesRead::new();

fn next_cache_tick() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TICK: AtomicU64 = AtomicU64::new(1);
    TICK.fetch_add(1, Ordering::Relaxed)
}

impl<T> FilesRead<T> {
    const fn new() -> Self {
        Self {
            by_path: OnceLock::new(),
        }
    }

    fn by_path(&self) -> &Mutex<HashMap<PathBuf, FileRead<T>>> {
        self.by_path.get_or_init(Mutex::default)
    }

    /// What was read of `file` when it was as `stamp` says.
    fn get(&self, file: &Path, stamp: FileStamp) -> Option<Arc<T>> {
        let mut by_path = lock(self.by_path());
        let hit = by_path.get_mut(file).filter(|hit| hit.stamp == stamp)?;
        hit.used = next_cache_tick();

        Some(Arc::clone(&hit.value))
    }

    /// Lets go of what was read of `file`.
    fn forget(&self, file: &Path) {
        lock(self.by_path()).remove(file);
    }

    /// Keeps `value`, read of `file` as `stamp` says. A file past the most kept takes the place
    /// of the one asked for longest ago.
    fn keep(&self, file: PathBuf, stamp: FileStamp, value: Arc<T>) {
        let mut by_path = lock(self.by_path());
        if by_path.len() >= MAX_FILES_READ
            && !by_path.contains_key(&file)
            && let Some(oldest) = by_path
                .iter()
                .min_by_key(|(_, kept)| kept.used)
                .map(|(path, _)| path.clone())
        {
            by_path.remove(&oldest);
        }

        by_path.insert(
            file,
            FileRead {
                stamp,
                used: next_cache_tick(),
                value,
            },
        );
    }
}

/// The pipeline the Hub shows for each issue or pull request, of those in `file`, a
/// `pipelines.json`, read again only when the file changed: the Hub is asked for often, and
/// for every monitored repository.
fn cached_disk_pipelines(file: &Path) -> Arc<BestBriefsMap> {
    let Some(stamp) = FileStamp::at(file) else {
        return Arc::default();
    };
    if let Some(best) = PIPELINES_READ.get(file, stamp) {
        return best;
    }

    let disk = pipeline::read_pipelines_summary(file);
    let best = Arc::new(index_best_pipeline_briefs(disk.iter()));
    // One that runs is read each time: its status can flip to `Failed`, when the process that
    // owns it exits, with no change to `pipelines.json`.
    if disk.iter().any(|p| p.status == PipelineStatus::Running) {
        PIPELINES_READ.forget(file);
    } else {
        PIPELINES_READ.keep(file.to_path_buf(), stamp, Arc::clone(&best));
    }

    best
}

/// The threads of `repo` by id, read again only when `threads.json` changed.
fn cached_disk_threads(repo: &Repo) -> Arc<HashMap<String, ThreadBrief>> {
    let file = repo.postil_dir().join("threads.json");
    let Some(stamp) = FileStamp::at(&file) else {
        return Arc::default();
    };
    if let Some(by_id) = THREADS_READ.get(&file, stamp) {
        return by_id;
    }

    // Never cache an error as an empty map: a transient read/parse failure must retry on the
    // next request rather than pinning missing PR URLs and thread states until rewrite.
    let Ok(list) = crate::thread::all(repo) else {
        return Arc::default();
    };
    let by_id: HashMap<String, ThreadBrief> = list
        .into_iter()
        .map(|t| {
            (
                t.id,
                ThreadBrief {
                    state: t.state,
                    tip: t.tip,
                    pull_request: t.pull_request,
                },
            )
        })
        .collect();
    let by_id = Arc::new(by_id);
    THREADS_READ.keep(file, stamp, Arc::clone(&by_id));

    by_id
}

/// Checks all local pipelines (live + persisted `pipelines.json`) and threads in `repo` for any
/// non-closed PR (`Open` preferred over `Merged`) attached to issue `number`, even if a newer
/// failed/discarded pipeline shadows it or the repository is not synced in Hub.
pub(crate) fn local_open_pr_for_issue(
    repo: &Repo,
    number: u64,
    live_pipeline_ids: &[String],
) -> Option<HubPipelinePrSummary> {
    let threads = cached_disk_threads(repo);
    if threads.is_empty() {
        return None;
    }

    let mut candidate_ids: Vec<String> = live_pipeline_ids.to_vec();
    for pipe in pipeline::read_pipelines_summary(&repo.pipelines_file()) {
        if pipe.kind == WorkKind::Issue
            && pipe.number == number
            && !candidate_ids.iter().any(|id| id == &pipe.id)
        {
            candidate_ids.push(pipe.id);
        }
    }

    let mut best: Option<HubPipelinePrSummary> = None;
    for id in candidate_ids {
        // GitHub's head of the pull request is not known here: commits not pushed are to push.
        let Some(pr) = threads.get(&id).and_then(|t| t.pr_summary(None, None)) else {
            continue;
        };
        match pr.state {
            crate::thread::PullState::Open => return Some(pr),
            crate::thread::PullState::Merged => {
                best.get_or_insert(pr);
            }
            crate::thread::PullState::Closed => {}
        }
    }

    best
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
        live_by_repo.insert(
            crate::hub::canonical_or_raw(root),
            index_best_pipeline_briefs(open_pipelines.iter()),
        );
    }
    attach_pipelines_with_repos(items, &live_by_repo, |path| {
        Repo::open(Path::new(path)).ok().map(Arc::new)
    });
}

type BestBriefsMap = HashMap<(WorkKind, u64), PipelineBrief>;

/// Where the pipelines of one repository's items are read from.
struct Sources<'a> {
    /// The repository, once it was asked for: `None` inside when it does not open.
    repo: OnceCell<Option<Arc<Repo>>>,
    /// The runner's own pipelines, when one is open on the repository.
    live: Option<&'a BestBriefsMap>,
    /// Else what its `pipelines.json` holds.
    disk: Arc<BestBriefsMap>,
    /// Its threads by id, read for the first item that has a pipeline.
    threads: OnceCell<Arc<HashMap<String, ThreadBrief>>>,
}

impl<'a> Sources<'a> {
    /// The sources for the items whose `repo_path` is `path`. `live_by_repo` is keyed by
    /// [`Repo::root`], which is canonical (git prints it with every link resolved), and so is
    /// the path the Hub lists a repository by (`HubManager::add_repo`): no path is resolved
    /// again here. A path written another way (a `hub.json` edited by hand) finds its runner
    /// by the root of the repository it opens.
    fn of(
        path: &str,
        live_by_repo: &'a HashMap<String, BestBriefsMap>,
        resolve_repo: impl Fn(&str) -> Option<Arc<Repo>>,
    ) -> Self {
        let repo = OnceCell::new();
        let mut live = live_by_repo.get(path);
        let mut disk = Arc::default();
        if let Some(opened) = repo.get_or_init(|| resolve_repo(path)) {
            if live.is_none() {
                live = live_by_repo.get(&*opened.root().to_string_lossy());
            }
            // Always consult the stamp-cached `pipelines.json` summary even when a live Runner
            // exists in this window, so pipelines started, finished, or stopped in another
            // window appear promptly and `runsElsewhere` polling stops when they end.
            disk = cached_disk_pipelines(&opened.pipelines_file());
        }

        Self {
            repo,
            live,
            disk,
            threads: OnceCell::new(),
        }
    }

    /// The pipeline shown for the item `key` names, if it has one. When both the runner and the
    /// file have one, it is the file's, unless this process owns the runner's and the file's is
    /// the same pipeline or ranks no higher ([`brief_rank`]).
    fn best(&self, key: (WorkKind, u64)) -> Option<&PipelineBrief> {
        let live = self.live.and_then(|map| map.get(&key));
        let disk = self.disk.get(&key);
        let (Some(live), Some(disk)) = (live, disk) else {
            return live.or(disk);
        };
        let live_stands = live.owner == PipelineOwner::Here
            && (live.id == disk.id || brief_rank(live) >= brief_rank(disk));

        Some(if live_stands { live } else { disk })
    }
}

/// As [`attach_pipelines`], resolving repository handles through `resolve_repo` and using live
/// in-memory pipeline briefs for every repo present in `live_by_repo` (open repo + pooled
/// background runners), keyed by [`Repo::root`], before falling back to `FileStamp`-cached
/// `pipelines.json` summaries.
pub(crate) fn attach_pipelines_with_repos(
    items: &mut [HubItem],
    live_by_repo: &HashMap<String, BestBriefsMap>,
    resolve_repo: impl Fn(&str) -> Option<Arc<Repo>>,
) {
    let mut by_path: HashMap<String, Sources<'_>> = HashMap::new();
    for item in items.iter_mut() {
        // Looked up first: `entry` would copy the path for every item, not once a repository.
        if !by_path.contains_key(&item.repo_path) {
            let sources = Sources::of(&item.repo_path, live_by_repo, &resolve_repo);
            by_path.insert(item.repo_path.clone(), sources);
        }

        let sources = &by_path[&item.repo_path];
        let Some(best) = sources.best((item.kind, item.number)) else {
            item.pipeline = None;
            continue;
        };

        let threads = sources.threads.get_or_init(|| {
            let repo = sources.repo.get_or_init(|| resolve_repo(&item.repo_path));
            repo.as_deref()
                .map_or_else(Arc::default, cached_disk_threads)
        });

        let head = (item.head_oid.as_deref(), item.head_as_of);
        item.pipeline = Some(summarize_pipeline(best, threads, head));
    }
}

fn pipeline_rank(p: &PipelineRun) -> (bool, u64, &str) {
    (p.status.is_active(), p.created_at, p.id.as_str())
}

fn brief_rank(p: &PipelineBrief) -> (bool, u64, &str) {
    (p.status.is_active(), p.created_at, p.id.as_str())
}

/// What the Hub shows of pipeline `best`, with its thread from `threads`. `head` is GitHub's
/// head of the item and since when it is known ([`HubItem::head_as_of`]): commits made on a
/// head the pull request moved on from are out of date, not to push ([`thread::unpushed`]).
///
/// [`thread::unpushed`]: crate::thread::unpushed
fn summarize_pipeline(
    best: &PipelineBrief,
    threads: &HashMap<String, ThreadBrief>,
    (head, head_as_of): (Option<&str>, Option<u64>),
) -> HubPipelineSummary {
    let thread = threads.get(&best.id);
    let pull_request = thread.and_then(|t| t.pr_summary(head, head_as_of));
    HubPipelineSummary {
        id: best.id.clone(),
        lane: best.lane,
        status: best.status,
        current_stage: best.current_stage,
        stages: best.stages.clone(),
        active_run_id: best.active_run_id.clone(),
        created_at: best.created_at,
        pull_request,
        pr_review_submitted: best.pr_review_submitted.clone(),
        findings_count: best.findings_count,
        history_count: best.history_count,
        decision: best.decision.clone(),
        writable_pr: best.writable_pr,
        head_oid: best.head_oid.clone(),
        thread_state: thread.map(|t| t.state.clone()),
        runs_elsewhere: best.owner == PipelineOwner::RunningElsewhere,
        waiting: best.waiting.clone(),
        autopilot_asks: best.autopilot_asks.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::evaluate_issue;
    use crate::hub::tests::sample_issue;

    /// A custom lane's pipeline for issue #80, its one stage run by `run_id`.
    fn pipe(id: &str, status: PipelineStatus, created_at: u64, run_id: &str) -> PipelineRun {
        use crate::run::pipeline::PipelineStageRecord;
        use crate::settings::CapabilityTier;

        PipelineRun {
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
            diff_left_out: None,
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
                effort: crate::effort::EffortChoice::default(),
                effort_ran: crate::effort::EffortRan::default(),
                command: String::new(),
                read_only: false,
                diverse: false,
                run_id: Some(run_id.to_owned()),
                status: StageStatus::Running,
                error: None,
                started_at: None,
                ended_at: None,
            }],
            plan: None,
            plan_edited: false,
            plan_by_engineer: false,
            plan_reply: None,
            plan_judge: None,
            accepted_proposals: Vec::new(),
            extra_instructions: None,
            ci_context: None,
            revision_feedback: None,
            revised_plan: None,
            evaluation: None,
            issue_words: None,
            talk: None,
            plan_read_to: None,
            findings: Vec::new(),
            memories: Vec::new(),
            implement_run_id: None,
            history_run_ids: Vec::new(),
            earlier_tries: Vec::new(),
            decision: None,
            pr_review_submitted: None,
            writable_pr: false,
            resolve_conflicts: false,
            conflict_base_oid: None,
            owner_pid: Some(std::process::id()),
            created_at,
            pull_text: None,
            autopilot: None,
            autopilot_end: None,
            own_check: None,
            seen: None,
        }
    }

    #[test]
    fn attach_pipelines_prefers_active_pipeline_and_resolves_current_stage_run_id() {
        let mut items = vec![evaluate_issue(
            "/tmp/r",
            "postil",
            sample_issue(80, "kill_group(0)", &["bug"]),
            Vec::new(),
            &[],
        )];

        let pipelines = vec![
            pipe("R5", PipelineStatus::Completed, 200, "R5"),
            pipe("R6", PipelineStatus::Running, 100, "R6"),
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

    /// Each stage of the summary carries its kind, so the page tells a plan stage from a
    /// build one whatever the lane calls it (#244).
    #[test]
    fn a_pipeline_summary_carries_each_stage_s_kind() {
        let mut run = pipe("R7", PipelineStatus::AwaitingGate, 100, "R7");
        let mut plan = run.stages[0].clone();
        plan.kind = StageKind::Plan;
        plan.label = "Architect / Planner".to_owned();

        let mut judge = run.stages[0].clone();
        judge.kind = StageKind::PlanJudge;
        run.stages.insert(0, judge);
        run.stages.insert(0, plan);
        let brief = PipelineBrief::from_run(&run);
        let summary = summarize_pipeline(&brief, &HashMap::new(), (None, None));
        let kinds: Vec<_> = summary.stages.iter().map(|s| s.kind).collect();
        assert_eq!(
            kinds,
            [StageKind::Plan, StageKind::PlanJudge, StageKind::Implement]
        );

        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["stages"][0]["kind"], "plan");
        assert_eq!(json["stages"][1]["kind"], "planJudge");
    }

    /// A stage that failed says why in the summary, so another repository's item can show it
    /// where Next lands (issue #380); one that did not fail says nothing.
    #[test]
    fn a_pipeline_summary_says_why_its_stage_failed() {
        let mut run = pipe("R20", PipelineStatus::Failed, 100, "R20");
        run.stages[0].status = StageStatus::Failed;
        run.stages[0].error = Some("needs you: nobody answered its agent's question".to_owned());
        let brief = PipelineBrief::from_run(&run);
        let summary = summarize_pipeline(&brief, &HashMap::new(), (None, None));
        let json = serde_json::to_value(&summary).unwrap();

        assert_eq!(
            json["stages"][0]["error"],
            "needs you: nobody answered its agent's question"
        );

        let running = pipe("R21", PipelineStatus::Running, 100, "R21");
        let brief = PipelineBrief::from_run(&running);
        let json = serde_json::to_value(summarize_pipeline(&brief, &HashMap::new(), (None, None)))
            .unwrap();
        assert!(json["stages"][0].get("error").is_none());
    }

    /// A review of another repository says how many findings it left, so that the Hub does not
    /// call it clean, and one that needs a decision says which, only while it waits for it.
    #[test]
    fn a_pipeline_summary_says_what_its_review_found_and_what_is_to_decide() {
        let finding = |id: &str| -> crate::review::Finding {
            serde_json::from_value(serde_json::json!({ "id": id, "text": "Off by one" })).unwrap()
        };
        let mut run = pipe("R11", PipelineStatus::NeedsDecision, 100, "R11");
        run.findings = vec![finding("F1"), finding("F2")];
        run.decision = Some(DecisionRequest {
            reason: "The issue names no store".to_owned(),
            questions: vec!["Where should valid tokens live?".to_owned()],
            options: Vec::new(),
        });
        let said = |run: &PipelineRun| {
            let brief = PipelineBrief::from_run(run);
            serde_json::to_value(summarize_pipeline(&brief, &HashMap::new(), (None, None))).unwrap()
        };

        let waits = said(&run);
        assert_eq!(waits["findingsCount"], 2);
        assert_eq!(
            waits["decision"]["questions"][0],
            "Where should valid tokens live?"
        );

        run.status = PipelineStatus::Completed;
        assert!(said(&run).get("decision").is_none());
    }

    /// Only a pipeline another process runs is marked for the page to read again on a timer:
    /// this process tells of its own, and one that ended changes no more.
    #[test]
    fn only_a_pipeline_another_process_runs_is_marked_as_running_elsewhere() {
        let elsewhere = |status, owner| {
            let mut run = pipe("R6", status, 100, "R6");
            run.owner_pid = owner;
            PipelineBrief::from_run(&run).owner == PipelineOwner::RunningElsewhere
        };
        // Pid 1 is never a test's.
        assert!(elsewhere(PipelineStatus::Running, Some(1)));
        assert!(!elsewhere(PipelineStatus::Completed, Some(1)));
        assert!(!elsewhere(
            PipelineStatus::Running,
            Some(std::process::id())
        ));
        assert!(!elsewhere(PipelineStatus::Running, None));
    }

    /// The pull request of a pipeline's thread says its commits are to push, out of date
    /// against a head read since the last push, or pushed when GitHub's head is the tip.
    #[test]
    fn a_pipeline_s_commits_made_on_a_head_its_pull_request_moved_on_from_are_out_of_date() {
        let mut run = pipe("R45", PipelineStatus::Completed, 100, "R45");
        run.kind = WorkKind::PullRequest;
        run.number = 19;
        let brief = PipelineBrief::from_run(&run);
        let thread = ThreadBrief {
            state: crate::thread::State::Open,
            tip: "f0ae8ac".to_owned(),
            pull_request: Some(crate::thread::PullRequest {
                url: "https://github.com/o/r/pull/19".to_owned(),
                state: crate::thread::PullState::Open,
                is_draft: Some(false),
                is_draft_at: None,
                last_pushed: Some("87d217a".to_owned()),
                last_pushed_at: Some(1_000),
                target_ref: None,
            }),
        };
        let threads = HashMap::from([("R45".to_owned(), thread)]);
        let pr = |head, read| {
            let summary = summarize_pipeline(&brief, &threads, (Some(head), read));
            let pr = summary.pull_request.unwrap();
            (pr.has_unpushed_commits, pr.out_of_date)
        };
        assert_eq!(pr("87d217a", Some(2_000)), (true, false));
        assert_eq!(pr("93417da", Some(2_000)), (false, true));
        assert_eq!(
            pr("93417da", Some(500)),
            (true, false),
            "read before the push"
        );
        assert_eq!(pr("93417da", None), (true, false), "settling");
        assert_eq!(
            pr("f0ae8ac", Some(2_000)),
            (false, false),
            "pushed from elsewhere"
        );

        let mut dropped = threads["R45"].clone();
        dropped.state = crate::thread::State::Discarded;
        let pr = dropped.pr_summary(Some("87d217a"), Some(2_000)).unwrap();
        assert!(!pr.has_unpushed_commits && !pr.out_of_date, "discarded");
    }

    #[test]
    fn cached_disk_threads_does_not_pin_transient_read_errors() {
        let dir = crate::testing::TempDir::new("hub-disk-threads-err");
        let status = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(status.success());

        let repo = Repo::open(dir.path()).unwrap();
        let file = repo.postil_dir().join("threads.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{corrupt json").unwrap();

        let first = cached_disk_threads(&repo);
        assert!(first.is_empty());

        // Overwrite with a valid record of the exact same stamp if coarse mtime: write a
        // valid threads.json and confirm the earlier error was not pinned in cache.
        let valid = serde_json::json!({
            "version": 6,
            "threads": [{
                "id": "R1",
                "branch": "postil/r1-t",
                "path": dir.path().join("wt"),
                "fork": "abc1234",
                "tip": "abc1234",
                "base": "main",
                "mode": "work",
                "state": "open",
                "skipped": [],
                "lastRun": 100
            }]
        });
        std::fs::write(&file, serde_json::to_vec(&valid).unwrap()).unwrap();

        let second = cached_disk_threads(&repo);
        assert!(second.contains_key("R1"));
    }
}
