//! Multi-stage Lane Pipeline orchestration (`Easy`, `Middle`, `Hard`) for implementing GitHub
//! Issues and reviewing Pull Requests inside isolated Postil worktrees.
//!
//! Each pipeline belongs to one thread (keyed by its first run id, e.g., `R12`), persists its
//! state in `<git dir>/postil/pipelines.json` so Plan Gates and stage history survive restarts,
//! and executes every stage as a real Postil [`Run`] in the thread's worktree.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::agents::{self, AgentChoice};
use crate::error::{Error, Result, error_chain};
use crate::files::{self, Stored, load_versioned, save_json_relaxed, write_atomically};
use crate::github::{self, PrReviewComment, PrReviewVerdict};
use crate::lane::{
    self, Lane, PlanDocument, PlanJudgeResult, PlanProposal, ResolvedStage, StageKind, TaskContext,
    WorkKind,
};
use crate::memory::{HubMemoryHit, HubRecallRequest};
use crate::notes::Prompt;
use crate::review::{self, Finding, MemoryBlock, MemoryNote, Work};
use crate::run::log::{Origin, Run};
use crate::run::{Content, Conversation, NewRun, Place, Runner};
use crate::settings::{CapabilityTier, Settings, TeamMemory};
use crate::skills;
use crate::standards;
use crate::sync::lock;
use crate::thread::Mode;
use crate::usage::now_secs;

const PIPELINES_VERSION: u32 = 1;

/// How many finished (completed, failed or stopped) pipelines `pipelines.json` keeps, the newest;
/// older ones are dropped as it is saved, with their diff files, so the file every state change
/// rewrites stays small. Active pipelines are always kept. A dropped pipeline's thread is left
/// as it is; its stages' run logs name no notes, so the next sweep of logs without notes
/// ([`Runner::delete_runs_without_notes`]) deletes them.
const MAX_FINISHED_PIPELINES: usize = 200;

/// Overall status of a Lane pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PipelineStatus {
    Running,
    AwaitingGate,
    Completed,
    Failed,
    Stopped,
}

impl PipelineStatus {
    /// True while the pipeline owns work on the issue/PR and blocks launching another run.
    pub(crate) const fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::AwaitingGate)
    }

    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::AwaitingGate => "awaiting plan approval",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
}

/// Execution status of an individual stage inside a pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum StageStatus {
    Pending,
    Running,
    Completed,
    Failed,
    Skipped,
}

/// Persisted record of one stage inside a [`PipelineRun`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PipelineStageRecord {
    pub(crate) index: usize,
    pub(crate) kind: StageKind,
    pub(crate) label: String,
    pub(crate) tier: CapabilityTier,
    pub(crate) agent: String,
    pub(crate) model: Option<String>,
    pub(crate) command: String,
    pub(crate) read_only: bool,
    pub(crate) diverse: bool,
    pub(crate) run_id: Option<String>,
    pub(crate) status: StageStatus,
    pub(crate) error: Option<String>,
}

/// Record of a PR review submitted to GitHub from Postil.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrSubmitted {
    pub(crate) verdict: PrReviewVerdict,
    pub(crate) comments_count: usize,
    pub(crate) submitted_at: u64,
}

/// Full persisted state of one Lane pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PipelineRun {
    /// Thread & first run id (`R12`).
    pub(crate) id: String,
    pub(crate) lane: Lane,
    pub(crate) kind: WorkKind,
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) url: String,
    pub(crate) labels: Vec<String>,
    pub(crate) base_branch: Option<String>,
    pub(crate) head_branch: Option<String>,
    /// Resolved PR head commit OID (used to fork the review worktree and pin `commit_id` on
    /// GitHub review submission).
    pub(crate) head_oid: Option<String>,
    /// The PR diff of a PR review pipeline, held by the process that made it. Stored apart, in
    /// `pipelines/<id>.diff`, which a load leaves on disk ([`Runner::pr_diff`] reads it for a
    /// prompt, a review's submission or its diff on the page). Never serialized: not
    /// into `pipelines.json`, and not to the page, which does not read it. Shared, so the many
    /// copies of the pipeline list ([`Runner::pipelines`]) do not copy it.
    #[serde(skip)]
    pub(crate) pr_diff: Option<Arc<str>>,
    pub(crate) human_gate: bool,
    pub(crate) use_memory: bool,
    pub(crate) status: PipelineStatus,
    /// Index in `stages` currently running or waiting at the gate.
    pub(crate) current_stage: usize,
    pub(crate) stages: Vec<PipelineStageRecord>,
    pub(crate) plan: Option<PlanDocument>,
    pub(crate) plan_reply: Option<String>,
    pub(crate) plan_judge: Option<PlanJudgeResult>,
    pub(crate) accepted_proposals: Vec<String>,
    pub(crate) extra_instructions: Option<String>,
    /// What the server found of a CI failure for a run that fixes it (the failing job's log, or
    /// the failing checks), kept apart from the engineer's instructions: it is the repository's
    /// text, and approving or revising the plan leaves it as it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ci_context: Option<String>,
    /// The engineer's latest feedback from the Plan Gate (Revise), kept so a Plan stage that
    /// fails and is retried plans again with it rather than without.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) revision_feedback: Option<String>,
    pub(crate) findings: Vec<Finding>,
    pub(crate) memories: Vec<HubMemoryHit>,
    pub(crate) implement_run_id: Option<String>,
    /// Superseded run IDs (e.g. from prior Plan Gate revisions) kept so their logs aren't purged.
    pub(crate) history_run_ids: Vec<String>,
    pub(crate) pr_review_submitted: Option<PrSubmitted>,
    /// True when a `PullRequest` pipeline runs in writable "Fix & Ready" mode on the PR's head
    /// branch rather than read-only review mode.
    pub(crate) writable_pr: bool,
    /// PID of the Postil process that launched/owns this pipeline. With that process's owner
    /// lock ([`hold_owner_lock`]) it tells a pipeline still running in another window from one
    /// stranded by a crash, in [`load_pipelines`] and [`read_pipelines_summary`].
    pub(crate) owner_pid: Option<u32>,
    pub(crate) created_at: u64,
    /// The [`fingerprint`] of the file's copy as this process last read or wrote it: a file
    /// copy that no longer matches was changed by another process since, and a save takes it
    /// over this one's unless this process owns the pipeline ([`theirs_on_disk`]). Never
    /// stored.
    #[serde(skip)]
    pub(crate) seen: Option<u64>,
}

impl PipelineRun {
    /// The work its stages do: an issue's for a pull request in writable "Fix & Ready" mode,
    /// whose stages implement as an issue's do, else its own kind.
    fn stage_work(&self) -> WorkKind {
        if self.writable_pr {
            WorkKind::Issue
        } else {
            self.kind
        }
    }

    /// The task as the prompts give it, with `diff`, the PR's ([`Runner::pr_diff`]).
    fn task_context(&self, diff: Option<Arc<str>>) -> TaskContext {
        TaskContext {
            kind: self.kind,
            number: self.number,
            title: self.title.clone(),
            body: self.body.clone(),
            url: self.url.clone(),
            labels: self.labels.clone(),
            base_branch: self.base_branch.clone(),
            head_branch: self.head_branch.clone(),
            diff,
        }
    }

    /// Every run id the pipeline holds: its own (its thread's first run), those of its
    /// history, and its stages'.
    pub(super) fn run_ids(&self) -> impl Iterator<Item = &str> {
        let stages = self.stages.iter().filter_map(|st| st.run_id.as_deref());
        std::iter::once(self.id.as_str())
            .chain(self.history_run_ids.iter().map(String::as_str))
            .chain(stages)
    }

    /// Stops the pipeline, failing a stage that was running with `why`.
    fn stop(&mut self, why: &str) {
        self.status = PipelineStatus::Stopped;
        for stage in &mut self.stages {
            if stage.status == StageStatus::Running {
                stage.status = StageStatus::Failed;
                stage.error = Some(why.to_owned());
            }
        }
    }

    /// Where the pipeline goes once its stage `current` completed: on to the next stage, set
    /// running, or to its end.
    fn move_on(&mut self, current: usize) -> Step {
        let mut next = current + 1;
        // Skip write-capable Final Judge & Fixer when reviewers found zero issues.
        if self.stage_work() == WorkKind::Issue
            && self.findings.is_empty()
            && let Some(judge) = self.stages.get_mut(next)
            && judge.kind == StageKind::ReviewJudge
        {
            judge.status = StageStatus::Skipped;
            next += 1;
        }
        let Some(stage) = self.stages.get_mut(next) else {
            self.status = PipelineStatus::Completed;
            return Step::Done {
                read_only: self.stages.iter().all(|s| s.read_only),
            };
        };
        stage.status = StageStatus::Running;
        self.current_stage = next;
        Step::Launch(next)
    }

    fn memory_block(&self) -> MemoryBlock {
        let notes: Vec<MemoryNote> = self
            .memories
            .iter()
            .map(|hit| MemoryNote {
                id: hit.id.clone(),
                kind: hit.kind.clone().unwrap_or_else(|| "context".to_owned()),
                // A recall pointer names neither: the block shows the summary alone.
                author: String::new(),
                summary: hit.summary.clone(),
                body: String::new(),
            })
            .collect();
        MemoryBlock::new(notes)
    }

    fn stage_choice(&self, index: usize) -> Option<AgentChoice> {
        let stage = self.stages.get(index)?;
        Some(AgentChoice {
            name: stage.agent.clone(),
            command: stage.command.clone(),
            model: stage.model.clone(),
        })
    }

    fn accepted_proposal_items(&self) -> Vec<PlanProposal> {
        let Some(judge) = &self.plan_judge else {
            return Vec::new();
        };
        judge
            .proposals
            .iter()
            .filter(|p| self.accepted_proposals.contains(&p.id))
            .cloned()
            .collect()
    }
}

/// Per-stage agent/model override sent when launching a customized lane roster.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StageOverride {
    pub(crate) agent: String,
    #[serde(default)]
    pub(crate) model: Option<String>,
}

/// Request payload to start a new Lane pipeline (`POST /api/lane/start`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StartPipelineRequest {
    pub(crate) lane: Lane,
    #[serde(default)]
    pub(crate) base_lane: Option<Lane>,
    #[serde(default)]
    pub(crate) stage_overrides: Vec<StageOverride>,
    pub(crate) kind: WorkKind,
    pub(crate) number: u64,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) body: String,
    #[serde(default)]
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) labels: Vec<String>,
    #[serde(default)]
    pub(crate) base_branch: Option<String>,
    #[serde(default)]
    pub(crate) head_branch: Option<String>,
    #[serde(default)]
    pub(crate) head_oid: Option<String>,
    #[serde(default)]
    pub(crate) human_gate: Option<bool>,
    #[serde(default)]
    pub(crate) memories: Vec<HubMemoryHit>,
    /// When true on `WorkKind::PullRequest`, launches a writable worktree attached to the PR's
    /// head branch so agents can fix CI/comments and push updates to make the PR ready.
    #[serde(default)]
    pub(crate) writable_pr: bool,
    /// Whether the target PR is currently a draft on GitHub (hydrated from Hub cache).
    #[serde(default)]
    pub(crate) is_draft: Option<bool>,
    /// The engineer's instructions for the run, if any.
    #[serde(default)]
    pub(crate) extra_instructions: Option<String>,
    /// Pre-approved plan produced in Hub Planning Mode: attached to the pipeline and skips
    /// redundant Stage 1/2 planning stages when launching an issue implementation lane.
    #[serde(default)]
    pub(crate) approved_plan: Option<PlanDocument>,
    /// Set by the server for a writable PR run whose checks fail, never read from a request:
    /// see [`PipelineRun::ci_context`].
    #[serde(skip)]
    pub(crate) ci_context: Option<String>,
    /// The pull request's head `ci_context` was read at, set with it. The run starts from the
    /// head as it is when it starts, which a push since may have moved: the failure read at an
    /// older one is then let go, as it may be gone, rather than sent after.
    #[serde(skip)]
    pub(crate) ci_context_head: Option<String>,
}

/// Request payload to approve a paused Hard Lane Plan Gate (`POST /api/lane/gate/approve`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ApproveGateRequest {
    pub(crate) pipeline: String,
    #[serde(default)]
    pub(crate) accepted_proposals: Vec<String>,
    #[serde(default)]
    pub(crate) extra_instructions: Option<String>,
}

/// Request payload to ask the Hard Lane Planner to revise its plan (`POST /api/lane/gate/revise`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ReviseGateRequest {
    pub(crate) pipeline: String,
    pub(crate) feedback: String,
}

/// Request payload to submit a PR review to GitHub (`POST /api/pr/submit-review`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SubmitPrReviewRequest {
    #[serde(default)]
    pub(crate) pipeline: Option<String>,
    pub(crate) number: u64,
    pub(crate) verdict: PrReviewVerdict,
    #[serde(default)]
    pub(crate) body: String,
    #[serde(default)]
    pub(crate) comments: Vec<PrReviewComment>,
    /// When the page last showed the pipeline's review posted (its `submittedAt`), or `None`
    /// when it showed it unposted: one posted since, from another window, is not posted again
    /// unseen.
    #[serde(default)]
    pub(crate) last_submitted_at: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PipelinesFile {
    version: u32,
    pipelines: Vec<PipelineRun>,
}

/// The run ids of the pipelines file, each with its pipeline's id, as read at `stamp`
/// ([`Runner::thread_of_pipeline_run`]).
#[derive(Debug)]
pub(super) struct RunsOnDisk {
    stamp: crate::repo::FileStamp,
    owners: HashMap<String, String>,
}

/// Every run id of the pipelines in `file` (each pipeline's own, its stages', and those of
/// its history), with its pipeline's id. Empty when the file cannot be read, or a newer
/// Postil wrote it.
fn runs_in(file: &Path) -> HashMap<String, String> {
    /// What is read of the file: each pipeline's run ids, and nothing of its task, plan or
    /// findings, which are most of the file and are not kept here.
    #[derive(Deserialize)]
    struct Ids {
        pipelines: Vec<IdsOf>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct IdsOf {
        id: String,
        history_run_ids: Vec<String>,
        stages: Vec<StageId>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct StageId {
        run_id: Option<String>,
    }
    let Stored::Current(stored) = load_versioned::<Ids>(file, PIPELINES_VERSION) else {
        return HashMap::new();
    };
    let mut owners = HashMap::new();
    for pipeline in stored.pipelines {
        let stages = pipeline.stages.into_iter().filter_map(|stage| stage.run_id);
        for run in pipeline.history_run_ids.into_iter().chain(stages) {
            owners.entry(run).or_insert_with(|| pipeline.id.clone());
        }
        owners.entry(pipeline.id.clone()).or_insert(pipeline.id);
    }
    owners
}

/// The lock a Postil process holds for as long as its runner of the repository whose
/// pipelines are in `file` lives: `<git dir>/postil/owners/<pid>.lock`.
fn owner_lock_file(file: &Path, pid: u32) -> PathBuf {
    file.parent()
        .unwrap_or_else(|| Path::new("."))
        .join("owners")
        .join(format!("{pid}.lock"))
}

/// How many times [`hold_owner_lock`] asks for the lock, and how long it waits between asks
/// found held: another window's probe ([`other_owner_alive`]) holds it only as it looks.
const OWNER_LOCK_TRIES: usize = 10;
const OWNER_LOCK_RETRY: Duration = Duration::from_millis(5);

/// Why [`hold_owner_lock`] could not take the lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OwnerLockFailure {
    /// Held all the while it was asked for: another window's probe, or something else.
    Busy,
    /// Not to be had here: the file system locks no files.
    Unavailable,
    /// Its folder or file could not be made or opened, for now (too many files open, a full
    /// disk, a folder another user made): the lock may be had later, so nothing goes on
    /// without it.
    Io,
}

/// This process's owner lock for the pipelines in `file` ([`owner_lock_file`]), held until it
/// is dropped, which removes it. Without it, a pipeline this process ran would read as
/// interrupted to other windows, which could resume or stop it under it ([`Runner::claim_owner`]).
pub(super) fn hold_owner_lock(file: &Path) -> std::result::Result<OwnerLock, OwnerLockFailure> {
    use std::os::unix::fs::MetadataExt;
    let path = owner_lock_file(file, std::process::id());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|_| OwnerLockFailure::Io)?;
    }
    // Another window that finds the file unlocked takes its owner for gone and removes it
    // ([`other_owner_alive`]): between this open and the lock, it may remove the very file
    // opened here, and a lock on a file no longer at `path` would read as no owner at all. So
    // the lock counts only once `path` still names the file it is on; else it is taken again.
    // That probe also holds the lock for a moment as it looks: found held, it is asked for
    // again shortly, as the probe lets it go at once.
    for _ in 0..OWNER_LOCK_TRIES {
        let held = fs::File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(|_| OwnerLockFailure::Io)?;
        match held.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => {
                std::thread::sleep(OWNER_LOCK_RETRY);
                continue;
            }
            Err(fs::TryLockError::Error(_)) => {
                // Unlocked, the file would only say an owner is gone.
                drop(fs::remove_file(&path));
                return Err(OwnerLockFailure::Unavailable);
            }
        }
        let (Ok(locked), Ok(named)) = (held.metadata(), fs::metadata(&path)) else {
            continue;
        };
        if (locked.dev(), locked.ino()) == (named.dev(), named.ino()) {
            return Ok(OwnerLock { path, _held: held });
        }
    }
    Err(OwnerLockFailure::Busy)
}

/// This process's owner lock for the pipelines in `file`, shared by every runner of this
/// process on that repository: a lock is held per open file, so a second runner taking its own
/// would find the first's in the way (a runner closed but not yet dropped, say) and fail. The
/// lock goes, and its file with it, once the last runner holding it is dropped.
pub(super) fn shared_owner_lock(
    file: &Path,
) -> std::result::Result<Arc<OwnerLock>, OwnerLockFailure> {
    static HELD: Mutex<Vec<(PathBuf, std::sync::Weak<OwnerLock>)>> = Mutex::new(Vec::new());
    let path = owner_lock_file(file, std::process::id());
    let mut held = lock(&HELD);
    // One pass finds this repository's lock and forgets the ones every runner let go of.
    let mut found = None;
    held.retain(|(at, weak)| {
        let Some(live) = weak.upgrade() else {
            return false;
        };
        if *at == path {
            found = Some(live);
        }
        true
    });
    if let Some(found) = found {
        return Ok(found);
    }
    let shared = Arc::new(hold_owner_lock(file)?);
    held.push((path, Arc::downgrade(&shared)));
    Ok(shared)
}

/// A held owner lock ([`hold_owner_lock`]).
#[derive(Debug)]
pub(crate) struct OwnerLock {
    path: PathBuf,
    _held: fs::File,
}

impl Drop for OwnerLock {
    fn drop(&mut self) {
        // Removed before the lock goes with the file: an owner whose file is gone reads as
        // gone, as it is.
        drop(fs::remove_file(&self.path));
    }
}

/// Whether the Postil process `pid`, another than this one, still owns pipelines in `file`:
/// whether it holds its owner lock. Unlike asking whether some process has that pid, this
/// cannot be fooled by the pid's reuse after a crash or a restart. A lock found free is a
/// crashed owner's, and its file is removed.
fn other_owner_alive(file: &Path, pid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    let path = owner_lock_file(file, pid);
    // A file found unlocked may be one its owner let go of and removed after it was opened
    // here, with a new one made at `path` since (the owner's next runner): only a file `path`
    // still names says the owner is gone, and is removed; another is looked at in its place.
    for _ in 0..OWNER_LOCK_TRIES {
        let Ok(found) = fs::File::options().write(true).open(&path) else {
            return false;
        };
        match found.try_lock() {
            Err(fs::TryLockError::WouldBlock) => return true,
            Err(fs::TryLockError::Error(_)) => return false,
            Ok(()) => {}
        }
        let (Ok(locked), Ok(named)) = (found.metadata(), fs::metadata(&path)) else {
            // Nothing at `path` now: no owner holds it.
            return false;
        };
        if (locked.dev(), locked.ino()) == (named.dev(), named.ino()) {
            drop(fs::remove_file(&path));
            return false;
        }
    }
    // A new file each time it was looked at: an owner making them is alive.
    true
}

/// Advisory lock path alongside `<git dir>/postil/pipelines.json`.
fn pipelines_lock_file(file: &Path) -> PathBuf {
    file.with_extension("lock")
}

/// Externalized PR diff path `<git dir>/postil/pipelines/<id>.diff` so large diffs do not bloat
/// `pipelines.json`.
fn pipeline_diff_file(file: &Path, id: &str) -> PathBuf {
    file.parent()
        .unwrap_or_else(|| Path::new("."))
        .join("pipelines")
        .join(format!("{id}.diff"))
}

/// Removes externalized `.diff` files for `ids`, returning total bytes reclaimed.
fn remove_pipeline_diffs(file: &Path, ids: &[&str]) -> u64 {
    let mut freed = 0u64;
    for id in ids {
        let diff_path = pipeline_diff_file(file, id);
        let bytes = fs::metadata(&diff_path).map_or(0, |m| m.len());
        if fs::remove_file(&diff_path).is_ok() {
            freed = freed.saturating_add(bytes);
        }
    }
    freed
}

/// The diff of `p`, a PR review: the one it holds, made in this process, else the one saved
/// beside `file`, read when asked for rather than at load, as a long history of reviews would
/// otherwise be held whole for every project open. `None` for an issue, or a diff not read.
fn pr_diff_of(file: &Path, p: &PipelineRun) -> Option<Arc<str>> {
    if p.kind != WorkKind::PullRequest {
        return None;
    }
    p.pr_diff.clone().or_else(|| {
        fs::read_to_string(pipeline_diff_file(file, &p.id))
            .ok()
            .map(Arc::from)
    })
}

/// Marks a persisted `AwaitingGate` pipeline as `Stopped` on disk for a non-open monitored repo.
/// Its thread is left: discarding it needs the project's runner, so it is discarded from that
/// project, like any other thread.
///
/// # Errors
///
/// [`Error::NoSuchPipeline`] when the file has no such pipeline, and
/// [`Error::PipelineConflict`] when it is not awaiting plan approval, another live Postil
/// process owns it (that process would put the gate back on its next save), or the file is a
/// newer Postil's.
pub(crate) fn discard_persisted_gate(file: &Path, pipeline_id: &str) -> Result<()> {
    let _guard = files::lock(&pipelines_lock_file(file)).ok();
    let mut map = match load_versioned::<PipelinesFile>(file, PIPELINES_VERSION) {
        Stored::Current(stored) => stored
            .pipelines
            .into_iter()
            .map(|mut p| {
                p.seen = Some(fingerprint(&p));
                (p.id.clone(), p)
            })
            .collect::<HashMap<_, _>>(),
        // Not written over, as no save writes over it: the newer Postil's to change.
        Stored::Newer => {
            return Err(Error::PipelineConflict(format!(
                "the pipelines of this repository were saved by a newer Postil: discard \
                 pipeline {pipeline_id} there"
            )));
        }
        Stored::Nothing => HashMap::new(),
    };
    let Some(pipeline) = map.get_mut(pipeline_id) else {
        return Err(Error::NoSuchPipeline {
            id: pipeline_id.to_owned(),
        });
    };
    if pipeline.status != PipelineStatus::AwaitingGate {
        return Err(Error::PipelineConflict(format!(
            "pipeline {pipeline_id} is not awaiting plan approval"
        )));
    }
    // Another live Postil process holds this gate in memory, and its next save would put the
    // gate back: the discard is its to make.
    if pipeline
        .owner_pid
        .is_some_and(|pid| other_owner_alive(file, pid))
    {
        return Err(Error::PipelineConflict(format!(
            "pipeline {pipeline_id} is open in another Postil window: discard it there"
        )));
    }
    pipeline.status = PipelineStatus::Stopped;
    save_pipelines_unlocked(file, &mut map);
    Ok(())
}

/// Reads persisted pipelines without loading externalized `.diff` files.
pub(crate) fn read_pipelines_summary(file: &Path) -> Vec<PipelineRun> {
    if !file.exists() {
        return Vec::new();
    }
    match load_versioned::<PipelinesFile>(file, PIPELINES_VERSION) {
        Stored::Current(stored) => stored
            .pipelines
            .into_iter()
            .map(|mut p| {
                stop_if_interrupted(file, &mut p);
                p
            })
            .collect(),
        Stored::Newer | Stored::Nothing => Vec::new(),
    }
}

/// Marks `p`, read from `file`, stopped when it is running and no live Postil process owns it:
/// Postil exited or crashed while it ran, and it must not stay running for good. Returns
/// whether it was marked.
fn stop_if_interrupted(file: &Path, p: &mut PipelineRun) -> bool {
    if p.status != PipelineStatus::Running
        || p.owner_pid.is_some_and(|pid| other_owner_alive(file, pid))
    {
        return false;
    }
    p.stop("interrupted when Postil closed");
    true
}

/// Loads persisted pipelines from `<git dir>/postil/pipelines.json`.
/// Any pipeline that was still `Running` when Postil exited or crashed is marked `Stopped` so it
/// is never stranded permanently in `Running`, while a pipeline actively owned by another live
/// Postil process is left untouched.
pub(super) fn load_pipelines(file: &Path) -> HashMap<String, PipelineRun> {
    if !file.exists() {
        return HashMap::new();
    }
    let _guard = files::lock(&pipelines_lock_file(file)).ok();
    match load_versioned::<PipelinesFile>(file, PIPELINES_VERSION) {
        Stored::Current(stored) => {
            let mut changed = false;
            let mut map = HashMap::with_capacity(stored.pipelines.len());
            for mut p in stored.pipelines {
                p.seen = Some(fingerprint(&p));
                changed |= stop_if_interrupted(file, &mut p);
                map.insert(p.id.clone(), p);
            }
            if changed {
                save_pipelines_unlocked(file, &mut map);
            }
            map
        }
        Stored::Newer | Stored::Nothing => HashMap::new(),
    }
}

/// Saves `map` to `file`, under its lock ([`save_pipelines_dropping`]); whether it was saved.
/// A lock not had within [`files::LOCK_WAIT`] (another process stuck holding it) or not to be
/// made saves without it: the write is still atomic and still merges the file's copy, and a
/// save skipped instead would leave every later one waiting on that holder too.
fn save_pipelines(file: &Path, map: &mut HashMap<String, PipelineRun>) -> bool {
    let _guard = files::lock(&pipelines_lock_file(file)).ok();
    save_pipelines_unlocked(file, map)
}

/// The pipelines in `file` that a save of `map` must keep as the file has them, so that each
/// process's save neither drops nor rolls back another's pipelines. Read under the pipelines
/// lock, as the save is.
///
/// - One `map` does not hold: started since this map was loaded, by another Postil process or
///   by another runner of this one (a runner closing as a new one opens the repository). Not
///   one of `dropped`, which the save removes (a start that failed): putting it back would
///   leave a pipeline that never ran.
/// - One another process owns, when that process is alive: it changes them, so its copy is
///   newer than `map`'s.
/// - One this process does not own whose file copy changed since this process last read or
///   wrote it ([`PipelineRun::seen`]): another process moved it on (finished it, retried it,
///   sent its review, say), and this process's copy is older. One whose file copy is as this
///   process last saw it is kept as `map` has it (a stop, a discard, a review sent, or
///   marking it interrupted at the load), unless its owner still runs.
///
/// The save then takes the file's copies into `map` as well.
/// Returns the on-disk pipelines that should override `map`'s copies, along with their
/// fingerprints, or `None` when the file belongs to a newer Postil version (so the caller must
/// not overwrite it). Reads `pipelines.json` once.
fn theirs_on_disk(
    file: &Path,
    map: &HashMap<String, PipelineRun>,
    dropped: &[&str],
) -> Option<Vec<(PipelineRun, u64)>> {
    let stored = match load_versioned::<PipelinesFile>(file, PIPELINES_VERSION) {
        Stored::Current(stored) => stored,
        Stored::Nothing => return Some(Vec::new()),
        Stored::Newer => return None,
    };
    let ours = std::process::id();
    let keep = stored
        .pipelines
        .into_iter()
        .filter_map(|theirs| {
            let mine = map.get(&theirs.id);
            let passed_over = match mine {
                None => {
                    dropped.contains(&theirs.id.as_str())
                        && (theirs.owner_pid == Some(ours)
                            || (!theirs.status.is_active()
                                && !theirs
                                    .owner_pid
                                    .is_some_and(|pid| other_owner_alive(file, pid))))
                }
                Some(mine) => mine.owner_pid == Some(ours),
            };
            if passed_over {
                return None;
            }
            let print = fingerprint(&theirs);
            let kept = mine.is_none_or(|mine| {
                mine.seen != Some(print)
                    || theirs
                        .owner_pid
                        .is_some_and(|pid| other_owner_alive(file, pid))
            });
            kept.then_some((theirs, print))
        })
        .collect();
    Some(keep)
}

/// Zero-allocation `io::Write` sink that feeds bytes straight into a `Hasher`.
struct HashWriter<'a, H>(&'a mut H);

impl<H: std::hash::Hasher> std::io::Write for HashWriter<'_, H> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A hash of `pipeline` as the file stores it, to tell whether the file's copy changed since
/// this process read or wrote it ([`PipelineRun::seen`]). Within one process only.
fn fingerprint(pipeline: &PipelineRun) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    drop(serde_json::to_writer(HashWriter(&mut hasher), pipeline));
    hasher.finish()
}

fn save_pipelines_unlocked(file: &Path, map: &mut HashMap<String, PipelineRun>) -> bool {
    save_pipelines_dropping(file, map, &[])
}

/// Saves `map`, as [`save_pipelines_unlocked`], and removes `dropped` from the file: pipelines
/// the caller took out of `map`, which the file would otherwise keep as another runner's.
/// Whether the file was written: not when a newer Postil's is there, nor when writing failed.
fn save_pipelines_dropping(
    file: &Path,
    map: &mut HashMap<String, PipelineRun>,
    dropped: &[&str],
) -> bool {
    /// [`PipelinesFile`] as written: the pipelines by reference, so a save copies none of them.
    #[derive(Serialize)]
    struct Written<'a> {
        version: u32,
        pipelines: Vec<&'a PipelineRun>,
    }
    let Some(on_disk) = theirs_on_disk(file, map, dropped) else {
        return false;
    };
    let on_disk_ids: HashSet<&str> = on_disk.iter().map(|(p, _)| p.id.as_str()).collect();
    let mut pipelines: Vec<&PipelineRun> = map
        .values()
        .filter(|p| !on_disk_ids.contains(p.id.as_str()))
        .chain(on_disk.iter().map(|(p, _)| p))
        .collect();
    pipelines.sort_by(|a, b| newest_first(a, b));
    // Newest first: every active pipeline is kept, and the newest finished ones up to the cap.
    // So is each pull request's newest review not yet posted, beside the cap: pruned, its
    // findings would go unread, with no word. An older one of the same pull request is
    // superseded by it, and Autopilot reviews each push, so it counts as any other.
    let mut finished = 0usize;
    let mut pruned: Vec<String> = Vec::new();
    let mut unposted: HashSet<u64> = HashSet::new();
    pipelines.retain(|p| {
        if p.status.is_active() {
            return true;
        }
        let unposted_review = p.kind == WorkKind::PullRequest
            && !p.writable_pr
            && p.status == PipelineStatus::Completed
            && p.pr_review_submitted.is_none();
        if unposted_review && unposted.insert(p.number) {
            return true;
        }
        finished += 1;
        let kept = finished <= MAX_FINISHED_PIPELINES;
        if !kept {
            pruned.push(p.id.clone());
        }
        kept
    });
    // Only the pipelines kept get a diff file: one pruned here would be written to be removed.
    for p in &pipelines {
        if let Some(diff) = &p.pr_diff {
            let diff_path = pipeline_diff_file(file, &p.id);
            if !diff_path.exists() {
                drop(write_atomically(&diff_path, diff.as_bytes()));
            }
        }
    }
    let stored = Written {
        version: PIPELINES_VERSION,
        pipelines,
    };
    let saved = save_json_relaxed(file, &stored).is_ok();
    if saved {
        // Gone from memory as from the file, diff and all: a long day of reviews must not keep
        // every one, nor write it again at each save.
        for id in &pruned {
            drop(fs::remove_file(pipeline_diff_file(file, id)));
            map.remove(id);
        }
        // In the file now, as `map` holds them: a later change made elsewhere is newer.
        for pipeline in map.values_mut() {
            if !on_disk_ids.contains(pipeline.id.as_str()) {
                pipeline.seen = Some(fingerprint(pipeline));
            }
        }
    }
    // The file's copy, preferred to `map`'s, is the one to go by here too: a pipeline another
    // window finished must not stay running in this one's checks until it reopens. The diff
    // is not in the file, and is the same for both.
    for (mut theirs, print) in on_disk {
        if let Some(mine) = map.get_mut(&theirs.id) {
            let diff = mine.pr_diff.take();
            theirs.seen = Some(print);
            *mine = theirs;
            if mine.pr_diff.is_none() {
                mine.pr_diff = diff;
            }
        }
    }
    saved
}

/// The order pipelines are listed and kept in: the newest first.
fn newest_first(a: &PipelineRun, b: &PipelineRun) -> std::cmp::Ordering {
    b.created_at
        .cmp(&a.created_at)
        .then_with(|| b.id.cmp(&a.id))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StageOutcome {
    Continue,
    PauseAtGate,
    Failed,
}

/// What [`Runner::advance_pipeline`] does once a stage's end is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Launches the stage at this index, which the pipeline moved to.
    Launch(usize),
    /// Nothing more: the pipeline completed, with `read_only` when no stage of it could write.
    Done { read_only: bool },
    /// Nothing more: the pipeline failed, or waits at its Plan Gate.
    Rest,
}

fn apply_stage_output(
    pipeline: &mut PipelineRun,
    current: usize,
    ended_id: &str,
    reply_text: &str,
) -> StageOutcome {
    match pipeline.stages[current].kind {
        StageKind::Plan => {
            pipeline.plan_reply = Some(reply_text.to_owned());
            match lane::parse_plan(reply_text) {
                Ok(doc) => {
                    pipeline.plan = Some(doc);
                    StageOutcome::Continue
                }
                Err(err) => {
                    pipeline.stages[current].error = Some(err);
                    StageOutcome::Failed
                }
            }
        }
        StageKind::PlanJudge => match lane::parse_plan_judge(reply_text) {
            Ok(judged) => {
                // Default-select `must` and `should` proposals for convenience at the gate.
                pipeline.accepted_proposals = judged
                    .proposals
                    .iter()
                    .filter(|p| p.priority != "optional")
                    .map(|p| p.id.clone())
                    .collect();
                pipeline.plan_judge = Some(judged);
                if pipeline.human_gate {
                    StageOutcome::PauseAtGate
                } else {
                    StageOutcome::Continue
                }
            }
            Err(err) => {
                pipeline.stages[current].error = Some(err);
                StageOutcome::Failed
            }
        },
        StageKind::Implement => {
            pipeline.implement_run_id = Some(ended_id.to_owned());
            StageOutcome::Continue
        }
        StageKind::ReviewPropose => {
            let mem_block = pipeline.memory_block();
            let next_num = pipeline.findings.len() + 1;
            match review::findings_in(reply_text, next_num, &mem_block) {
                Ok(found) => {
                    pipeline.findings.extend(found);
                    StageOutcome::Continue
                }
                Err(err) => {
                    pipeline.stages[current].error = Some(err);
                    StageOutcome::Failed
                }
            }
        }
        StageKind::ReviewJudge => {
            if pipeline.stage_work() == WorkKind::Issue
                && let Some(problem) = unjudged(&pipeline.findings, reply_text)
            {
                pipeline.stages[current].error = Some(problem);
                return StageOutcome::Failed;
            }
            if pipeline.kind == WorkKind::PullRequest && !pipeline.writable_pr {
                let verdicts = lane::parse_pr_verdicts(reply_text);
                if !verdicts.is_empty() {
                    pipeline.findings.retain(|f| {
                        verdicts
                            .get(&f.id.to_ascii_uppercase())
                            .copied()
                            .unwrap_or(true)
                    });
                }
            }
            StageOutcome::Continue
        }
    }
}

/// Why an issue's judge, whose turn ended well, judged nothing: it was given `findings` and no
/// line of its `reply` names one of them beside a verdict ([`judges`]). A judge that could not
/// see the findings (a prompt its agent cut short, 2026-12-09) or that stopped to ask says so
/// in its reply and changes nothing; marked completed, the pipeline would offer its unreviewed
/// work as reviewed. `None` when there were
/// no findings to judge, or it judged at least one: a verdict line missed here for another
/// finding is not worth failing the stage over.
fn unjudged(findings: &[Finding], reply: &str) -> Option<String> {
    if findings.is_empty() {
        return None;
    }
    if findings.iter().any(|finding| judges(reply, &finding.id)) {
        return None;
    }
    let start: String = review::one_line(reply.trim()).chars().take(200).collect();
    Some(format!(
        "the judge gave no verdict on any of the {} findings, so none was applied; its reply \
         begins: {start}",
        findings.len()
    ))
}

/// Whether a line of `reply` gives finding `id` (`F1`) a verdict: names it, as a word of its
/// own, and says accepted or rejected. Looser than the `F1: accepted` the judge is asked for,
/// which [`lane::parse_pr_verdicts`] reads: a judge that did the work and wrote its verdicts as
/// a table (`| F1 | accepted |`) or with a dash (`F1 — rejected`) judged them, and its stage
/// must not fail for the format.
fn judges(reply: &str, id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    reply.lines().any(|line| {
        let line = line.to_ascii_lowercase();
        let named = line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == id);
        named && (line.contains("accept") || line.contains("reject"))
    })
}

/// Whether `pipeline` still waits for its stage `stage` to start: running, at that stage. A
/// stop, a failure or another launch since it was set going ends the wait.
fn awaits_launch(pipeline: &PipelineRun, stage: usize) -> bool {
    pipeline.status == PipelineStatus::Running
        && pipeline.current_stage == stage
        && stage < pipeline.stages.len()
}

/// Whether this process runs `pipeline`: it owns it, or no owner is recorded. A pipeline
/// another live Postil process owns is loaded as it is there ([`load_pipelines`]).
fn runs_here(pipeline: &PipelineRun) -> bool {
    pipeline
        .owner_pid
        .is_none_or(|pid| pid == std::process::id())
}

/// The error for a request on a pipeline another live Postil process holds in memory: what
/// this process changed would be rolled back by that one's next save, so it is refused here.
fn held_elsewhere(id: &str) -> Error {
    Error::PipelineConflict(format!(
        "pipeline {id} is open in another Postil window: act on it there"
    ))
}

/// The statuses an engineer's action on a pipeline acts on ([`Runner::take_up`]), and what the
/// refusal of a pipeline in another says it should be.
#[derive(Clone, Copy)]
struct Wanted {
    statuses: &'static [PipelineStatus],
    refusal: &'static str,
}

/// A Plan Gate's approve or revise.
const AT_GATE: Wanted = Wanted {
    statuses: &[PipelineStatus::AwaitingGate],
    refusal: "is not waiting at the Plan Gate",
};

/// A retry.
const FAILED_OR_STOPPED: Wanted = Wanted {
    statuses: &[PipelineStatus::Failed, PipelineStatus::Stopped],
    refusal: "is not failed or stopped",
};

/// The refusal of a start or a retry for issue or pull request `number` while `other`, an
/// active pipeline, holds it.
fn held_by(other: &PipelineRun, number: u64) -> Error {
    Error::PipelineActive(format!(
        "Pipeline {} is already {} for #{number}",
        other.id,
        other.status.label(),
    ))
}

/// The refusal of a start or a retry for issue or pull request `number` while a pipeline for
/// it is starting.
fn starting_already(number: u64) -> Error {
    Error::PipelineActive(format!("A pipeline is already starting for #{number}"))
}

/// The error of a stage launch the pipeline no longer waits for ([`awaits_launch`]).
fn stopped_before_launch(id: &str) -> Error {
    Error::PipelineConflict(format!(
        "pipeline {id} was stopped before its next stage could start"
    ))
}

/// The stages a start of `request` runs: those of its lane, or of the lane a custom one is
/// based on, for an issue's work when `writable_pr`; each with the agent and model the request
/// names in its place, when it names any.
///
/// # Errors
///
/// Those of [`lane::resolve_stages`] and of [`Settings::choice`], and [`Error::BadRequest`]
/// when the request names agents for another number of stages than the lane has.
fn stages_to_start(
    settings: &Settings,
    request: &StartPipelineRequest,
    writable_pr: bool,
) -> Result<Vec<ResolvedStage>> {
    let template_lane = match request.lane {
        Lane::Custom => match request.base_lane {
            Some(Lane::Custom) | None => Lane::Middle,
            Some(other) => other,
        },
        other => other,
    };
    let stage_kind = if writable_pr {
        WorkKind::Issue
    } else {
        request.kind
    };
    let mut resolved = lane::resolve_stages(settings, template_lane, stage_kind)?;
    if request.approved_plan.is_some() && stage_kind == WorkKind::Issue {
        let without_plan: Vec<ResolvedStage> = resolved
            .iter()
            .filter(|s| !matches!(s.kind, StageKind::Plan | StageKind::PlanJudge))
            .cloned()
            .collect();
        if !without_plan.is_empty() {
            resolved = without_plan;
        }
    }
    if request.stage_overrides.is_empty() {
        return Ok(resolved);
    }
    if request.stage_overrides.len() != resolved.len() {
        return Err(Error::BadRequest(format!(
            "stageOverrides length {} does not match {} stage(s) for {} lane",
            request.stage_overrides.len(),
            resolved.len(),
            template_lane.label(),
        )));
    }
    for (stage, ov) in resolved.iter_mut().zip(&request.stage_overrides) {
        let model = ov
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(ToOwned::to_owned);
        let choice = settings.choice(&ov.agent, model)?;
        stage.agent.clone_from(&choice.name);
        stage.model.clone_from(&choice.model);
        // The tier is the chosen agent's, not the one it replaced.
        stage.tier = crate::lane::tier_of(settings, &choice, stage.tier);
        stage.choice = choice;
    }
    for idx in 1..resolved.len() {
        let prev = &resolved[idx - 1];
        let curr_diverse = resolved[idx].agent != prev.agent || resolved[idx].model != prev.model;
        resolved[idx].diverse = curr_diverse;
    }
    Ok(resolved)
}

/// RAII guard removing an in-flight `(WorkKind, u64)` key from `Runner::starting_pipelines`.
struct StartReservation<'a> {
    runner: &'a Runner,
    key: (WorkKind, u64),
}

impl Drop for StartReservation<'_> {
    fn drop(&mut self) {
        lock(&self.runner.starting_pipelines).remove(&self.key);
    }
}

/// A pull request's place in `Runner::submitting_reviews`, given up when its post ends.
struct SubmitReservation<'a> {
    runner: &'a Runner,
    number: u64,
}

impl Drop for SubmitReservation<'_> {
    fn drop(&mut self) {
        lock(&self.runner.submitting_reviews).remove(&self.number);
    }
}

impl Runner {
    /// This process's pid as the owner of a pipeline it runs, taking its owner lock first
    /// when it holds none yet ([`shared_owner_lock`]). A lock that could not be taken is asked
    /// for again next time, not given up on for the runner's life.
    ///
    /// Where the file system locks no files, no window can tell another's pipelines from
    /// interrupted ones, and the pid is stamped all the same: refusing would leave the
    /// repository with no pipelines at all.
    ///
    /// # Errors
    ///
    /// [`Error::PipelineOwnerBusy`] when the lock was held all the while it was asked for:
    /// without it, the pid stamped on the pipeline would tell other windows its owner is gone
    /// ([`other_owner_alive`]).
    fn claim_owner(&self) -> Result<u32> {
        let mut owner = lock(&self.owner);
        if owner.is_none() {
            match shared_owner_lock(&self.repo.pipelines_file()) {
                Ok(held) => *owner = Some(held),
                Err(OwnerLockFailure::Busy) => return Err(Error::PipelineOwnerBusy),
                Err(OwnerLockFailure::Io) => {
                    return Err(Error::PipelineConflict(
                        "this window could not open its lock on the repository's pipelines \
                         (in .git/postil/owners): check that folder, and try again"
                            .to_owned(),
                    ));
                }
                Err(OwnerLockFailure::Unavailable) => {}
            }
        }
        Ok(std::process::id())
    }

    /// A copy of every pipeline for this repository, newest first, for the tests to read.
    #[cfg(test)]
    pub(crate) fn pipelines(&self) -> Vec<PipelineRun> {
        self.with_pipelines(|list| list.iter().copied().cloned().collect())
    }

    /// What `read` makes of every pipeline for this repository, newest first. Lent, not
    /// copied: the page's poll only serializes them, bodies, plans and findings included.
    pub(crate) fn with_pipelines<T>(&self, read: impl FnOnce(&[&PipelineRun]) -> T) -> T {
        let pipelines = lock(&self.pipelines);
        let mut list: Vec<&PipelineRun> = pipelines.values().collect();
        list.sort_by(|a, b| newest_first(a, b));
        read(&list)
    }

    /// Returns one pipeline by its root thread id.
    pub(crate) fn pipeline(&self, id: &str) -> Option<PipelineRun> {
        lock(&self.pipelines).get(id).cloned()
    }

    /// Run ids owned by any pipeline, this window's and those the file holds, which another
    /// window may have started since this one read it (so `delete_runs_without_notes` keeps
    /// their logs, a stage under way there included).
    pub(super) fn pipeline_run_ids(&self) -> HashSet<String> {
        let mut ids = HashSet::new();
        {
            let guard = lock(&self.pipelines);
            for p in guard.values() {
                ids.extend(p.run_ids().map(str::to_owned));
            }
        }
        // Each pipeline's own id is among its runs.
        self.with_runs_on_disk(|owners| ids.extend(owners.keys().cloned()));
        ids
    }

    /// Calls `read` with the run ids of the pipelines file, each with its pipeline's id
    /// ([`runs_in`]): read again only once the file changed, and only for its run ids, with no
    /// other window's owner lock looked at. `None` when there is no file.
    fn with_runs_on_disk<T>(&self, read: impl FnOnce(&HashMap<String, String>) -> T) -> Option<T> {
        let file = self.repo.pipelines_file();
        let stamp = crate::repo::FileStamp::at(&file)?;
        let mut cached = lock(&self.pipeline_runs_on_disk);
        let on_disk = match &mut *cached {
            Some(on_disk) if on_disk.stamp == stamp => on_disk,
            stale => stale.insert(RunsOnDisk {
                stamp,
                owners: runs_in(&file),
            }),
        };
        Some(read(&on_disk.owners))
    }

    /// Compact summary projection of the best (active, else newest) pipeline per `(WorkKind, u64)`
    /// without cloning full `PipelineRun` bodies, plans, or diffs.
    pub(crate) fn best_hub_pipelines(&self) -> HashMap<(WorkKind, u64), crate::hub::PipelineBrief> {
        let guard = lock(&self.pipelines);
        crate::hub::index_best_pipeline_briefs(guard.values())
    }

    /// Returns the root thread id if `run_id` is any stage of a pipeline (so `thread_of`
    /// resolves stage runs `R2..Rn` back to the pipeline's root worktree thread `R1`): this
    /// window's pipelines first, then the file's, which holds those another window started
    /// since this one read it.
    pub(super) fn thread_of_pipeline_run(&self, run_id: &str) -> Option<String> {
        if let Some(p) = lock(&self.pipelines)
            .values()
            .find(|p| p.run_ids().any(|id| id == run_id))
        {
            return Some(p.id.clone());
        }
        // Most runs are no pipeline's, and end here.
        self.with_runs_on_disk(|owners| owners.get(run_id).cloned())?
    }

    /// Concise git commit subject for a pipeline stage run (e.g. `Issue #42 — Implement`),
    /// avoiding dumping multi-KB agent prompts into git history.
    pub(super) fn pipeline_commit_label(&self, run_id: &str) -> Option<String> {
        let guard = lock(&self.pipelines);
        for p in guard.values() {
            if let Some(st) = p
                .stages
                .iter()
                .find(|st| st.run_id.as_deref() == Some(run_id))
            {
                let kind = match p.kind {
                    WorkKind::Issue => "Issue",
                    WorkKind::PullRequest => "PR",
                };
                return Some(format!(
                    "{kind} #{} — {} ({})",
                    p.number,
                    st.label,
                    p.title.trim()
                ));
            }
        }
        None
    }

    /// Whether any pipeline this process runs is currently running (including inter-stage
    /// transitions). One another Postil process runs, loaded as running ([`load_pipelines`]),
    /// keeps nothing busy here.
    pub(super) fn has_running_pipeline(&self) -> bool {
        lock(&self.pipelines)
            .values()
            .any(|p| p.status == PipelineStatus::Running && runs_here(p))
    }

    /// Whether a pipeline this process runs is running in thread `thread`, whose id it has: its
    /// next stage starts on the reader thread of the one that ended, with no request.
    pub(super) fn runs_pipeline_in(&self, thread: &str) -> bool {
        lock(&self.pipelines)
            .get(thread)
            .is_some_and(|p| p.status == PipelineStatus::Running && runs_here(p))
    }

    /// Whether any pipeline this process runs is under way: running, or waiting at its Plan
    /// Gate. A project with one is kept open: closed, its gate would no longer count toward
    /// Autopilot's limit of one pipeline per repository.
    pub(crate) fn has_active_pipeline(&self) -> bool {
        lock(&self.pipelines)
            .values()
            .any(|p| p.status.is_active() && runs_here(p))
    }

    /// Tells the page a pipeline changed: its runs and pipelines are read again, and so is the
    /// Hub, which shows each item's pipeline. Called with the pipelines let go, and only for a
    /// pipeline's own change: a run's part is no change of the Hub's
    /// ([`super::Signals::hub`]).
    pub(super) fn pipeline_changed(&self) {
        (self.notify)();
        (self.hub_notify)();
    }

    /// Marks every `Running` pipeline this process runs as `Stopped` when the project or app
    /// closes. One another Postil process runs is left to it: it is still running there.
    pub(super) fn stop_all_pipelines(&self) {
        let mut map = lock(&self.pipelines);
        let mut changed = false;
        for pipeline in map.values_mut() {
            if pipeline.status == PipelineStatus::Running && runs_here(pipeline) {
                pipeline.stop("stopped: Postil closed the project");
                changed = true;
            }
        }
        if changed {
            save_pipelines(&self.repo.pipelines_file(), &mut map);
            drop(map);
            self.pipeline_changed();
        }
    }

    /// Fails a running pipeline stage when `Runner::start` or `Runner::launch` fails before the
    /// agent ever enters `on_event` (e.g., worktree creation, spawn, or session open error).
    pub(super) fn fail_pipeline_run(&self, thread_id: &str, run_id: &str, error: String) {
        let mut map = lock(&self.pipelines);
        let Some(pipeline) = map.get_mut(thread_id) else {
            return;
        };
        if pipeline.status != PipelineStatus::Running {
            return;
        }
        let current = pipeline.current_stage;
        if pipeline
            .stages
            .get(current)
            .and_then(|s| s.run_id.as_deref())
            != Some(run_id)
        {
            return;
        }
        pipeline.status = PipelineStatus::Failed;
        pipeline.stages[current].status = StageStatus::Failed;
        pipeline.stages[current].error = Some(error);
        save_pipelines(&self.repo.pipelines_file(), &mut map);
        drop(map);
        // The Hub alone: the caller tells of the run that failed, and with it of its pipeline.
        (self.hub_notify)();
    }

    /// Puts `prior` back after the launch of its stage `stage` failed, as the gate or the
    /// failure was before the engineer's approve, revise or retry. Only while the pipeline
    /// still waits for that launch ([`awaits_launch`]) with no run recorded: a stop that came
    /// in meanwhile is the engineer's latest word, and undoing it would bring back a gate or a
    /// failure they had dismissed.
    fn undo_failed_launch(&self, prior: PipelineRun, stage: usize) {
        let mut map = lock(&self.pipelines);
        let Some(current) = map.get_mut(&prior.id) else {
            return;
        };
        if awaits_launch(current, stage) && current.stages[stage].run_id.is_none() {
            // The file holds the launch's copy, which `current` saw: the copy put back is
            // this process's change to it, not a stale one.
            let seen = current.seen;
            *current = prior;
            current.seen = seen;
            save_pipelines(&self.repo.pipelines_file(), &mut map);
            drop(map);
            // A read between the launch's save and this one saw a stage running.
            self.pipeline_changed();
        }
    }

    /// Fails stage `stage`, which `advance_pipeline` moved the pipeline to and which could
    /// not start, with `error`. Not once the pipeline moved on meanwhile: a pipeline stopped
    /// while its next stage was launching stays stopped.
    fn fail_unstarted_stage(&self, thread_id: &str, stage: usize, error: &Error) {
        let mut map = lock(&self.pipelines);
        let Some(pipeline) = map
            .get_mut(thread_id)
            .filter(|pipeline| awaits_launch(pipeline, stage))
        else {
            return;
        };
        pipeline.status = PipelineStatus::Failed;
        pipeline.stages[stage].status = StageStatus::Failed;
        pipeline.stages[stage].error = Some(error_chain(error));
        save_pipelines(&self.repo.pipelines_file(), &mut map);
    }

    /// Starts a new Lane pipeline (`Easy`, `Middle`, or `Hard`) for a GitHub Issue or PR.
    ///
    /// # Errors
    ///
    /// [`Error::PipelineActive`] when a pipeline for the same item is active or starting, and
    /// errors from stage resolution, git `HEAD` lookup, or launching the first stage.
    pub(crate) fn start_pipeline(
        self: &Arc<Self>,
        request: StartPipelineRequest,
        settings: &Settings,
    ) -> Result<PipelineRun> {
        if request.title.trim().is_empty() {
            return Err(Error::BadRequest(
                "pipeline task title cannot be blank".to_owned(),
            ));
        }
        // Reserve `(kind, number)` before slow I/O (`gh pr diff`, memory recall, worktree setup)
        // so concurrent launches for the same issue/PR cannot race past this guard.
        let key = (request.kind, request.number);
        self.refuse_if_active_in_file(key, None)?;
        {
            let mut starting = lock(&self.starting_pipelines);
            if starting.contains(&key) {
                return Err(starting_already(request.number));
            }
            if let Some(existing) = lock(&self.pipelines)
                .values()
                .find(|p| (p.kind, p.number) == key && p.status.is_active())
            {
                return Err(held_by(existing, request.number));
            }
            starting.insert(key);
        }
        let _reservation = StartReservation { runner: self, key };
        let is_draft = request.is_draft;
        let (draft, fork) = self.new_pipeline(request, settings)?;
        self.launch_first_stage(draft, fork, settings.team_memory(), is_draft)
    }

    /// The pipeline a start of `request` makes, its first stage running with no run yet, and
    /// the commit its thread forks from. It has no id until its first run has one
    /// ([`Runner::launch_first_stage`]). A pull request's diff and head are asked of `gh`
    /// ([`Runner::pull_request_to_start_on`]).
    fn new_pipeline(
        &self,
        mut request: StartPipelineRequest,
        settings: &Settings,
    ) -> Result<(PipelineRun, String)> {
        let writable_pr = request.kind == WorkKind::PullRequest && request.writable_pr;
        let resolved = stages_to_start(settings, &request, writable_pr)?;
        // Checked before `gh` is asked for the PR's diff: a request that cannot start is
        // refused as such, whether or not `gh` is there.
        if writable_pr
            && request
                .head_branch
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
        {
            return Err(Error::BadRequest(format!(
                "PR #{} is missing a head branch name; sync Hub before launching writable Fix & Ready mode",
                request.number
            )));
        }
        let human_gate = request
            .human_gate
            .unwrap_or(settings.lanes().hard_human_gate);

        // Fetch PR diff and resolve the PR's head commit when reviewing a PR so the read-only
        // worktree checks out the PR's actual code rather than the engineer's local HEAD.
        let (pr_diff, head_oid, fork) = if request.kind == WorkKind::PullRequest {
            let (diff, head_oid, fork) =
                self.pull_request_to_start_on(&mut request, writable_pr)?;
            (Some(diff), head_oid, fork)
        } else {
            let fork = self.repo.head()?.ok_or(Error::NoCommit)?;
            (None, request.head_oid.take(), fork)
        };

        // Read at another head than the run starts from (pushed to since), the failure may be
        // gone: it is let go rather than sent after.
        let ci_context = request.ci_context.take().filter(|_| {
            request
                .ci_context_head
                .as_deref()
                .is_none_or(|read_at| head_oid.as_deref() == Some(read_at))
        });

        // Enrich with hippius-mem recalls when team memory is enabled (or auto and ready).
        let use_memory = settings.team_memory().resolve(self.memory.is_ready());
        let memories = if use_memory {
            self.memories_to_start_with(&mut request)
        } else {
            Vec::new()
        };

        let stages: Vec<PipelineStageRecord> = resolved
            .iter()
            .enumerate()
            .map(|(index, s)| PipelineStageRecord {
                index,
                kind: s.kind,
                label: s.label.clone(),
                tier: s.tier,
                agent: s.agent.clone(),
                model: s.model.clone(),
                command: s.choice.command.clone(),
                read_only: s.read_only,
                diverse: s.diverse,
                run_id: None,
                status: if index == 0 {
                    StageStatus::Running
                } else {
                    StageStatus::Pending
                },
                error: None,
            })
            .collect();

        let draft = PipelineRun {
            id: String::new(),
            lane: request.lane,
            kind: request.kind,
            number: request.number,
            title: request.title,
            body: request.body,
            url: request.url,
            labels: request.labels,
            base_branch: request.base_branch,
            head_branch: request.head_branch,
            head_oid,
            pr_diff,
            human_gate,
            use_memory,
            status: PipelineStatus::Running,
            current_stage: 0,
            stages,
            plan: request.approved_plan,
            plan_reply: None,
            plan_judge: None,
            accepted_proposals: Vec::new(),
            extra_instructions: request.extra_instructions,
            ci_context,
            revision_feedback: None,
            findings: Vec::new(),
            memories,
            implement_run_id: None,
            history_run_ids: Vec::new(),
            pr_review_submitted: None,
            writable_pr,
            owner_pid: Some(self.claim_owner()?),
            created_at: now_secs(),
            seen: None,
        };
        Ok((draft, fork))
    }

    /// What a pipeline for the pull request of `request` starts on: its diff, its head commit
    /// as the pipeline records it, and the commit its thread forks from, which is that head
    /// in this repository. Takes the request's head commit, and sets its base branch to the
    /// one GitHub names and, for a writable run, its head branch.
    ///
    /// # Errors
    ///
    /// [`Error::NoGh`] or [`Error::GitHub`] when `gh` is missing or gives no diff, and
    /// [`Error::BadRequest`] for a writable run of a fork's pull request or of one whose head
    /// `gh` cannot read, and when the head commit is not in this repository and cannot be
    /// fetched.
    fn pull_request_to_start_on(
        &self,
        request: &mut StartPipelineRequest,
        writable_pr: bool,
    ) -> Result<(Arc<str>, Option<String>, String)> {
        let number = request.number;
        let search_path = self.agents.wait();
        let gh = agents::find_program("gh", &search_path).ok_or(Error::NoGh)?;
        // Fetch diff, PR metadata, and the remote PR ref concurrently so startup pays one
        // network round-trip instead of three sequential ones. If a push landed while the
        // initial fetch raced ahead of `pr_head`, fetch once more below when `head` is not
        // yet in the local object store.
        let remote = self.repo.default_remote().ok().flatten();
        let (fetched, diff, read_head) = std::thread::scope(|scope| {
            let fetch_handle = scope.spawn(|| {
                remote
                    .as_deref()
                    .and_then(|r| self.repo.fetch_pr_head(r, number, &search_path).ok())
            });
            let head_handle =
                scope.spawn(|| github::pr_head(&gh, self.repo.root(), &search_path, number));
            let diff = github::pr_diff(&gh, self.repo.root(), &search_path, number);
            let fetched = fetch_handle
                .join()
                .expect("fetch_pr_head thread does not panic");
            let read_head = head_handle.join().expect("pr_head thread does not panic");
            (fetched, diff, read_head)
        });
        let diff = diff?;
        if let Ok(head) = &read_head
            && let Some(base) = &head.base_branch
        {
            request.base_branch = Some(base.clone());
        }
        if writable_pr {
            // Fix & Ready pushes to the head's branch in this repository: of a fork's pull
            // request, that would be another branch here (its `main` this one's), and the
            // pull request would not change. The page's branch name is not taken either.
            let head = read_head.as_ref().map_err(|error| {
                Error::BadRequest(format!(
                    "could not read where PR #{number}'s branch is, so Fix & Ready cannot push \
                     to it: {error}"
                ))
            })?;
            if head.from_fork {
                return Err(Error::BadRequest(format!(
                    "PR #{number} comes from a fork: Fix & Ready pushes to a branch of this \
                     repository, which would not update it. Review it instead"
                )));
            }
            if let Some(branch) = &head.branch {
                request.head_branch = Some(branch.clone());
            }
        }
        let gh_head = read_head.ok().and_then(|head| head.oid);
        let local = |oid: &str| self.repo.resolve_commit(oid).ok().flatten();
        let asked_head = request.head_oid.take();
        let resolved_pr_head = match gh_head {
            Some(head) => {
                let found = local(&head).or_else(|| {
                    remote.as_deref().and_then(|r| {
                        drop(self.repo.fetch_pr_head(r, number, &search_path));
                        local(&head)
                    })
                });
                Some(found.ok_or_else(|| {
                    Error::BadRequest(format!(
                        "PR #{number} is at {head}, which the default remote did not give: fetch \
                         the pull request's head, then start again"
                    ))
                })?)
            }
            None => fetched.or_else(|| asked_head.as_deref().and_then(local)),
        };
        let fork = resolved_pr_head.clone().ok_or_else(|| {
            Error::BadRequest(format!(
                "could not resolve or fetch PR #{number} head commit from the git remote"
            ))
        })?;
        Ok((Arc::from(diff), resolved_pr_head.or(asked_head), fork))
    }

    /// The team memories a new pipeline carries: those `request` names, taken from it, else
    /// what a recall for its title and labels finds once team memory is ready.
    fn memories_to_start_with(&self, request: &mut StartPipelineRequest) -> Vec<HubMemoryHit> {
        if !request.memories.is_empty() {
            return std::mem::take(&mut request.memories);
        }
        if !self.memory.is_ready() {
            return Vec::new();
        }
        let repo_name = self.repo.memory_name();
        let query = format!("{} {}", request.title, request.labels.join(" "));
        self.memory
            .recall_for_hub_repo(&HubRecallRequest {
                repo_dir: self.repo.root(),
                repo_name: repo_name.as_deref(),
                query: &query,
                limit: 6,
                wait_for_check: false,
            })
            // A recall that failed starts the pipeline without memories, as one that found
            // none would: the pipeline's work does not wait on them.
            .unwrap_or_default()
    }

    /// Launches the first stage of `draft`, a new pipeline, in a new thread forked at `fork`,
    /// and returns the pipeline, whose id is that run's. A pipeline whose stage could not
    /// start is taken back out of the list and the file. `is_draft` is whether its pull
    /// request is a draft, for the thread of a writable run.
    fn launch_first_stage(
        self: &Arc<Self>,
        mut draft: PipelineRun,
        fork: String,
        team_memory: TeamMemory,
        is_draft: Option<bool>,
    ) -> Result<PipelineRun> {
        let first_prompt = self.build_stage_prompt(&draft, 0, None);
        let first_stage = &draft.stages[0];
        let first_agent = draft
            .stage_choice(0)
            .expect("pipeline always has at least one stage");
        let thread_mode = match draft.kind {
            WorkKind::Issue => Mode::Work,
            WorkKind::PullRequest if draft.writable_pr => Mode::Work,
            WorkKind::PullRequest => Mode::Read,
        };
        let thread_title = match draft.kind {
            WorkKind::Issue => format!("issue-{} {}", draft.number, draft.title),
            WorkKind::PullRequest => format!("pr-{} {}", draft.number, draft.title),
        };
        let stage_read_only = first_stage.read_only;
        let skill_task = Some(skills::for_pipeline_stage(
            draft.stage_work(),
            first_stage.kind,
            stage_read_only,
        ));

        let new = NewRun {
            agent: first_agent,
            memory: team_memory,
            origin: Origin::Notes,
            conversation: Conversation::Fresh,
            review: None,
            review_recall: None,
            stage_read_only,
            skill_task,
            place: Place::New {
                fork,
                title: thread_title,
                mode: thread_mode,
            },
        };

        // Register the pipeline *before* `launch` spawns the agent thread so a fast-exiting
        // agent cannot race ahead of `self.pipelines` registration in `advance_pipeline`. It
        // has its id from then on, and none while it is not registered.
        let launch_result = self.launch(self.slots(), new, |run_id| {
            let root_id = run_id.to_owned();
            draft.id.clone_from(&root_id);
            draft.stages[0].run_id = Some(root_id.clone());
            if draft.stages[0].kind == StageKind::Implement {
                draft.implement_run_id = Some(root_id.clone());
            }
            // Saved here, under `runs/active.lock`, before the run's log is made: another
            // window's sweep of logs without notes (`pipeline_run_ids`) then never finds the
            // log before the file names it, at the cost of a run start in another window
            // waiting out this save.
            {
                let mut map = lock(&self.pipelines);
                map.insert(root_id, draft.clone());
                save_pipelines(&self.repo.pipelines_file(), &mut map);
            }
            Ok(Content {
                notes: Vec::new(),
                prompt: Prompt {
                    text: first_prompt,
                    files: Vec::new(),
                },
            })
        });
        if let Err(error) = launch_result {
            if !draft.id.is_empty() {
                self.drop_failed_start(&draft.id);
            }
            return Err(error);
        }
        if draft.writable_pr && !draft.id.is_empty() && !draft.url.is_empty() {
            self.record_pull_request(&draft, is_draft);
        }
        self.pipeline_changed();
        Ok(draft)
    }

    /// Takes pipeline `id`, whose first stage could not start, back out of the list and the
    /// file, its diff too.
    fn drop_failed_start(&self, id: &str) {
        let mut map = lock(&self.pipelines);
        map.remove(id);
        let file = self.repo.pipelines_file();
        let _guard = files::lock(&pipelines_lock_file(&file)).ok();
        save_pipelines_dropping(&file, &mut map, &[id]);
        // Its saved diff too: no pipeline names it now, and a later one given the same id
        // would load it as its own.
        drop(fs::remove_file(pipeline_diff_file(&file, id)));
        drop(map);
        // A read between the launch's save and this one saw the pipeline.
        self.pipeline_changed();
    }

    /// Records on the thread of `pipeline`, a writable run of a pull request, the pull
    /// request it pushes to; `is_draft` is whether that is a draft.
    fn record_pull_request(&self, pipeline: &PipelineRun, is_draft: Option<bool>) {
        drop(crate::thread::update(&self.repo, &pipeline.id, |stored| {
            // Record the PR's real base branch (not whichever branch the main worktree
            // happened to have checked out) so `push_pull_request` never refuses a push
            // when the engineer has their own PR branch checked out locally.
            if pipeline.base_branch.is_some() {
                stored.base.clone_from(&pipeline.base_branch);
            }
            stored.pull_request = Some(crate::thread::PullRequest {
                url: pipeline.url.clone(),
                state: crate::thread::PullState::Open,
                is_draft,
                last_pushed: pipeline.head_oid.clone(),
                target_ref: pipeline.head_branch.clone(),
            });
        }));
    }

    /// Approves a paused Hard Lane Plan Gate and launches Stage 3 (`Implement`).
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchPipeline`] if the pipeline does not exist, and
    /// [`Error::PipelineConflict`] if it is not waiting at the gate.
    pub(crate) fn approve_pipeline_gate(
        self: &Arc<Self>,
        request: ApproveGateRequest,
    ) -> Result<PipelineRun> {
        let refreshed = self.load_pipeline_from_file(&request.pipeline);
        let (prior, next_index) = {
            let mut map = lock(&self.pipelines);
            let pipeline = self.take_up(&mut map, &request.pipeline, AT_GATE, refreshed)?;
            let prior = self.claim(pipeline)?;
            pipeline.accepted_proposals = request.accepted_proposals;
            pipeline.extra_instructions = request.extra_instructions;
            // Saturating: `current_stage` comes from a file, which may hold anything.
            let next = pipeline.current_stage.saturating_add(1);
            if next >= pipeline.stages.len() {
                pipeline.status = PipelineStatus::Completed;
                let snapshot = pipeline.clone();
                save_pipelines(&self.repo.pipelines_file(), &mut map);
                drop(map);
                self.pipeline_changed();
                return Ok(snapshot);
            }
            pipeline.current_stage = next;
            pipeline.stages[next].status = StageStatus::Running;
            save_pipelines(&self.repo.pipelines_file(), &mut map);
            (prior, next)
        };
        self.launch_or_put_back(prior, next_index, None)
    }

    /// Sends feedback back to Stage 1 (`Plan`) from a paused Hard Lane Plan Gate.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] for blank feedback, [`Error::NoSuchPipeline`] if the pipeline does
    /// not exist, and [`Error::PipelineConflict`] if it is not waiting at the gate.
    pub(crate) fn revise_pipeline_gate(
        self: &Arc<Self>,
        request: &ReviseGateRequest,
    ) -> Result<PipelineRun> {
        if request.feedback.trim().is_empty() {
            return Err(Error::BadRequest(
                "provide revision feedback for the planner".to_owned(),
            ));
        }
        let refreshed = self.load_pipeline_from_file(&request.pipeline);
        let prior = {
            let mut map = lock(&self.pipelines);
            let pipeline = self.take_up(&mut map, &request.pipeline, AT_GATE, refreshed)?;
            let prior = self.claim(pipeline)?;
            pipeline.current_stage = 0;
            pipeline.plan = None;
            pipeline.plan_reply = None;
            pipeline.plan_judge = None;
            pipeline.accepted_proposals.clear();
            pipeline.revision_feedback = Some(request.feedback.clone());
            pipeline.findings.clear();
            for (idx, stage) in pipeline.stages.iter_mut().enumerate() {
                if let Some(old_run) = stage.run_id.take()
                    && !pipeline.history_run_ids.contains(&old_run)
                {
                    pipeline.history_run_ids.push(old_run);
                }
                stage.status = if idx == 0 {
                    StageStatus::Running
                } else {
                    StageStatus::Pending
                };
                stage.error = None;
            }
            save_pipelines(&self.repo.pipelines_file(), &mut map);
            prior
        };
        self.launch_or_put_back(prior, 0, Some(&request.feedback))
    }

    /// Retries a `Failed` or `Stopped` pipeline from its failed/current stage without losing
    /// prior completed stages or the thread's worktree.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchPipeline`] when the pipeline does not exist, and
    /// [`Error::PipelineConflict`] when it is not failed or stopped, or another pipeline is
    /// active for the same item.
    pub(crate) fn retry_pipeline(self: &Arc<Self>, pipeline_id: &str) -> Result<PipelineRun> {
        let key = lock(&self.pipelines)
            .get(pipeline_id)
            .map(|pipeline| (pipeline.kind, pipeline.number));
        if let Some(key) = key {
            self.refuse_if_active_in_file(key, Some(pipeline_id))?;
        }
        let refreshed = self.load_pipeline_from_file(pipeline_id);
        let (prior, retry_index) = {
            // In `start_pipeline`'s order, which holds both while it checks the same.
            let starting = lock(&self.starting_pipelines);
            let mut map = lock(&self.pipelines);
            let key = {
                let pipeline = self.take_up(&mut map, pipeline_id, FAILED_OR_STOPPED, refreshed)?;
                (pipeline.kind, pipeline.number)
            };
            // One active pipeline per issue or PR, as `start_pipeline` keeps: one started for
            // it since this one stopped holds it now.
            if starting.contains(&key) {
                return Err(starting_already(key.1));
            }
            if let Some(other) = map
                .values()
                .find(|p| p.id != pipeline_id && (p.kind, p.number) == key && p.status.is_active())
            {
                return Err(held_by(other, key.1));
            }
            drop(starting);
            let pipeline = map
                .get_mut(pipeline_id)
                .expect("taken up above, under the same lock");
            let prior = self.claim(pipeline)?;
            let stage_idx = pipeline
                .stages
                .iter()
                .position(|s| s.status == StageStatus::Failed)
                .unwrap_or(pipeline.current_stage)
                .min(pipeline.stages.len().saturating_sub(1));
            if let Some(old_run) = pipeline.stages[stage_idx].run_id.take()
                && !pipeline.history_run_ids.contains(&old_run)
            {
                pipeline.history_run_ids.push(old_run);
            }
            pipeline.stages[stage_idx].status = StageStatus::Running;
            pipeline.stages[stage_idx].error = None;
            pipeline.current_stage = stage_idx;
            save_pipelines(&self.repo.pipelines_file(), &mut map);
            (prior, stage_idx)
        };
        self.launch_or_put_back(prior, retry_index, None)
    }

    /// Pipeline `id` from `map`, which the caller has locked, for an engineer's gate action or
    /// retry: merges `refreshed` (read outside `self.pipelines` by
    /// [`Runner::load_pipeline_from_file`]), checks `wanted` statuses and that stages exist, and
    /// refuses if held by another live Postil process.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchPipeline`] when there is none, [`Error::PipelineConflict`] when another
    /// process holds it ([`held_elsewhere`]) or its status is not one `wanted` holds, and
    /// [`Error::BadRequest`] when it has no stages.
    fn take_up<'m>(
        &self,
        map: &'m mut HashMap<String, PipelineRun>,
        id: &str,
        wanted: Wanted,
        refreshed: Option<(PipelineRun, u64, bool)>,
    ) -> Result<&'m mut PipelineRun> {
        Self::apply_refreshed_pipeline(map, id, refreshed);
        let pipeline = map
            .get_mut(id)
            .ok_or_else(|| Error::NoSuchPipeline { id: id.to_owned() })?;
        self.refuse_if_held_elsewhere(pipeline)?;
        if !wanted.statuses.contains(&pipeline.status) {
            return Err(Error::PipelineConflict(format!(
                "pipeline {id} {}",
                wanted.refusal
            )));
        }
        if pipeline.stages.is_empty() {
            return Err(Error::BadRequest(format!("pipeline {id} has no stages")));
        }
        Ok(pipeline)
    }

    /// Sets `pipeline`, which [`Runner::take_up`] checked, running and owned by this process,
    /// and returns its copy from before, for [`Runner::undo_failed_launch`].
    ///
    /// # Errors
    ///
    /// Those of [`Runner::claim_owner`], with `pipeline` left as it was.
    fn claim(&self, pipeline: &mut PipelineRun) -> Result<PipelineRun> {
        let owner = self.claim_owner()?;
        let prior = pipeline.clone();
        pipeline.status = PipelineStatus::Running;
        pipeline.owner_pid = Some(owner);
        Ok(prior)
    }

    /// Launches stage `stage` of the pipeline `prior` was before [`Runner::claim`], and returns
    /// the pipeline as it now is; puts `prior` back when the stage could not start.
    fn launch_or_put_back(
        self: &Arc<Self>,
        prior: PipelineRun,
        stage: usize,
        revision_feedback: Option<&str>,
    ) -> Result<PipelineRun> {
        let id = prior.id.clone();
        if let Err(error) = self.launch_next_pipeline_stage(&id, stage, revision_feedback) {
            self.undo_failed_launch(prior, stage);
            return Err(error);
        }
        // Gone only if its stage failed at once and it was then pruned as an old finished one.
        self.pipeline(&id).ok_or(Error::NoSuchPipeline { id })
    }

    /// Submits a PR review (selected findings + engineer notes) to GitHub via `gh`.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `request` names no pull request, or a pipeline that is not
    /// this repository's review of PR `number`; [`Error::PipelineConflict`] while a review of
    /// it is being posted from this window already, or when its record, read again from the
    /// file (another window may have posted it), says it was posted at another time than the
    /// page last showed; [`Error::NoGh`] or [`Error::GitHub`] when
    /// `gh` is missing or fails. A review posted but whose pipeline could not be saved as having
    /// sent it is no error: it is on GitHub, and its outcome says so in `not_recorded`
    /// ([`Error::ReviewNotRecorded`]'s message), with the comments left out of it.
    pub(crate) fn submit_pr_review(
        &self,
        request: &SubmitPrReviewRequest,
    ) -> Result<github::PrReviewOutcome> {
        if request.number == 0 {
            return Err(Error::BadRequest("there is no PR #0".to_owned()));
        }
        if !lock(&self.submitting_reviews).insert(request.number) {
            return Err(Error::PipelineConflict(format!(
                "a review of PR #{} is being posted already: wait for it",
                request.number
            )));
        }
        let _posting = SubmitReservation {
            runner: self,
            number: request.number,
        };
        // The pipeline's head commit and diff place the inline comments: another PR's would
        // pin the review to a commit that is not this PR's, or fold comments wrongly.
        let (commit_id, pr_diff) = match request.pipeline.as_deref() {
            None => (None, None),
            Some(pid) => {
                // Read outside `self.pipelines` so another window's file lock cannot stall reads.
                let refreshed = self.load_pipeline_from_file(pid);
                let mut map = lock(&self.pipelines);
                Self::apply_refreshed_pipeline(&mut map, pid, refreshed);
                // One no longer kept (finished, and pruned past the newest 200) is said to be
                // gone, not to be another PR's review.
                let pipeline = map
                    .get(pid)
                    .ok_or_else(|| Error::NoSuchPipeline { id: pid.to_owned() })?;
                let pipeline = Some(pipeline)
                    .filter(|p| p.kind == WorkKind::PullRequest && p.number == request.number)
                    .ok_or_else(|| {
                        Error::BadRequest(format!(
                            "pipeline {pid:?} is not a review of PR #{} in this repository",
                            request.number
                        ))
                    })?;
                // Its owner, another window still open, keeps its record: one sent from here
                // would be dropped by that window's next save, and the review sent twice.
                self.refuse_if_held_elsewhere(pipeline)?;
                let posted = pipeline
                    .pr_review_submitted
                    .as_ref()
                    .map(|s| s.submitted_at);
                if posted != request.last_submitted_at {
                    return Err(Error::PipelineConflict(format!(
                        "the review of PR #{} was posted since this page showed it: look at it \
                         again before posting",
                        request.number
                    )));
                }
                (pipeline.head_oid.clone(), self.pr_diff(pipeline))
            }
        };
        let search_path = self.agents.wait();
        let gh = agents::find_program("gh", &search_path).ok_or(Error::NoGh)?;
        let mut outcome = github::submit_pr_review(
            &gh,
            self.repo.root(),
            &search_path,
            &github::PrReviewSubmission {
                number: request.number,
                verdict: request.verdict,
                body: &request.body,
                comments: &request.comments,
                commit_id: commit_id.as_deref(),
                diff: pr_diff.as_deref(),
            },
        )?;
        if let Some(pid) = &request.pipeline {
            let mut map = lock(&self.pipelines);
            if let Some(pipeline) = map.get_mut(pid) {
                pipeline.pr_review_submitted = Some(PrSubmitted {
                    verdict: request.verdict,
                    comments_count: outcome.inline_posted + outcome.folded_into_body,
                    submitted_at: now_secs(),
                });
            }
            // Kept only in memory, it would be forgotten at the next start, and the review
            // offered to be sent again. A save puts no pipeline into `map`, so one it holds
            // after it was there to take the record.
            let saved = save_pipelines(&self.repo.pipelines_file(), &mut map);
            let kept = map
                .get(pid)
                .is_some_and(|pipeline| pipeline.pr_review_submitted.is_some());
            drop(map);
            if !(saved && kept) {
                outcome.not_recorded = Some(
                    Error::ReviewNotRecorded {
                        number: request.number,
                    }
                    .to_string(),
                );
            }
        }
        self.pipeline_changed();
        Ok(outcome)
    }

    /// Discards pipeline `id` at the engineer's word (a Plan Gate's Discard): stops it, and
    /// discards its thread. A stage run under way is asked to stop first, since a thread with
    /// a live run cannot be ended ([`Error::TurnRunning`]); a helper thread waits for it to
    /// end, ends the agent if it has not stopped after [`super::FORCE_AFTER`], and then
    /// discards the thread. Without that the agent would run on in a pipeline shown as
    /// discarded. Ending the thread is best effort: one already ended, or never made, is
    /// left as it is.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchPipeline`] when there is no pipeline `id`, here or in the file: `id` is
    /// then at most a thread of the engineer's own, which is not this request's to discard.
    /// [`Error::PipelineConflict`] when another live Postil process owns the pipeline: its
    /// next save would undo the discard, so it is that process's to make.
    pub(crate) fn discard_pipeline(self: &Arc<Self>, id: &str) -> Result<()> {
        let refreshed = self.load_pipeline_from_file(id);
        {
            let mut map = lock(&self.pipelines);
            Self::apply_refreshed_pipeline(&mut map, id, refreshed);
            let pipeline = map
                .get(id)
                .ok_or_else(|| Error::NoSuchPipeline { id: id.to_owned() })?;
            self.refuse_if_held_elsewhere(pipeline)?;
        }
        self.stop_pipeline(id);
        let live = {
            let slots = self.slots();
            slots.by_thread.get(id).and_then(|slot| {
                slot.run
                    .as_ref()
                    .filter(|run| run.state().live())
                    .map(|run| run.state().header.id.clone())
            })
        };
        let Some(run) = live else {
            drop(self.end_thread(id, super::Ending::Discard));
            return Ok(());
        };
        drop(self.cancel(&run));
        let runner = Arc::clone(self);
        let thread = id.to_owned();
        let waited = std::thread::Builder::new()
            .name("pipeline-discard".to_owned())
            .spawn(move || runner.discard_when_idle(&thread, &run));
        drop(waited);
        Ok(())
    }

    /// Refuses a start or retry for `key` while the pipelines file holds another active
    /// pipeline for it (`except` is the one retried): one another window started, which this
    /// one's list does not hold until it reopens. Read before this window's own check, so not
    /// under its locks; two windows starting in the same instant can still both pass.
    fn refuse_if_active_in_file(&self, key: (WorkKind, u64), except: Option<&str>) -> Result<()> {
        let on_disk = read_pipelines_summary(&self.repo.pipelines_file());
        match on_disk.iter().find(|p| {
            Some(p.id.as_str()) != except && (p.kind, p.number) == key && p.status.is_active()
        }) {
            Some(other) => Err(held_by(other, key.1)),
            None => Ok(()),
        }
    }

    /// Reads pipeline `id` from `pipelines.json` outside `self.pipelines`, downgrading any
    /// `Running` pipeline whose owner process is gone ([`stop_if_interrupted`]). Returns
    /// `None` when this process already owns `id`, or when the file has no current entry for
    /// `id`.
    fn load_pipeline_from_file(&self, id: &str) -> Option<(PipelineRun, u64, bool)> {
        if lock(&self.pipelines)
            .get(id)
            .is_some_and(|mine| mine.owner_pid == Some(std::process::id()))
        {
            return None;
        }
        let file = self.repo.pipelines_file();
        let _guard = files::lock(&pipelines_lock_file(&file)).ok();
        let Stored::Current(stored) = load_versioned::<PipelinesFile>(&file, PIPELINES_VERSION)
        else {
            return None;
        };
        let mut theirs = stored.pipelines.into_iter().find(|p| p.id == id)?;
        let print = fingerprint(&theirs);
        let interrupted = stop_if_interrupted(&file, &mut theirs);
        Some((theirs, print, interrupted))
    }

    /// Takes a pre-read file copy of pipeline `id` (from [`Runner::load_pipeline_from_file`])
    /// into `map` when another Postil process moved it on since this one last read or wrote it
    /// ([`PipelineRun::seen`]), or its dead owner caused [`stop_if_interrupted`] to downgrade
    /// it, and this process still does not own it.
    fn apply_refreshed_pipeline(
        map: &mut HashMap<String, PipelineRun>,
        id: &str,
        refreshed: Option<(PipelineRun, u64, bool)>,
    ) {
        let Some((mut theirs, print, interrupted)) = refreshed else {
            return;
        };
        if let Some(mine) = map.get(id) {
            if mine.owner_pid == Some(std::process::id()) {
                return;
            }
            if mine.seen == Some(print) && !(interrupted && mine.status == PipelineStatus::Running)
            {
                return;
            }
            // The diff is kept beside the file, not in it.
            if theirs.pr_diff.is_none() {
                theirs.pr_diff.clone_from(&mine.pr_diff);
            }
        }
        theirs.seen = Some(print);
        map.insert(id.to_owned(), theirs);
    }

    /// The diff `pipeline`, a PR review, was made on ([`pr_diff_of`]).
    pub(crate) fn pr_diff(&self, pipeline: &PipelineRun) -> Option<Arc<str>> {
        pr_diff_of(&self.repo.pipelines_file(), pipeline)
    }

    /// [`held_elsewhere`] when another live Postil process owns `pipeline`.
    pub(super) fn refuse_if_held_elsewhere(&self, pipeline: &PipelineRun) -> Result<()> {
        if pipeline
            .owner_pid
            .is_some_and(|pid| other_owner_alive(&self.repo.pipelines_file(), pid))
        {
            return Err(held_elsewhere(&pipeline.id));
        }
        Ok(())
    }

    /// Whether `thread` has local commits that have neither been applied nor pushed to its PR.
    pub(super) fn has_unapplied_or_unpushed(t: &crate::thread::Thread) -> bool {
        matches!(
            t.state,
            crate::thread::State::Open | crate::thread::State::Evicted
        ) && t.tip != t.fork
            && t.pull_request
                .as_ref()
                .is_none_or(|pr| pr.last_pushed.as_deref() != Some(t.tip.as_str()))
    }

    /// Merges any pipelines on disk that another window created or updated into `map` (called
    /// under `pipelines.lock` before deletion checks).
    fn refresh_pipelines_from_disk(file: &Path, map: &mut HashMap<String, PipelineRun>) {
        let Stored::Current(stored) = load_versioned::<PipelinesFile>(file, PIPELINES_VERSION)
        else {
            return;
        };
        let ours = std::process::id();
        for mut theirs in stored.pipelines {
            let print = fingerprint(&theirs);
            theirs.seen = Some(print);
            let replace = match map.get(&theirs.id) {
                None => true,
                Some(mine) => {
                    mine.owner_pid != Some(ours)
                        && (mine.seen != Some(print)
                            || theirs
                                .owner_pid
                                .is_some_and(|pid| other_owner_alive(file, pid)))
                }
            };
            if replace {
                map.insert(theirs.id.clone(), theirs);
            }
        }
    }

    /// Removes a single finished pipeline `id` from memory, `pipelines.json`, and its `.diff`
    /// file, returning its owned run ids and bytes freed from the `.diff` file.
    ///
    /// # Errors
    ///
    /// [`Error::PipelineConflict`] if the pipeline is active, held by another live Postil
    /// window, or `pipelines.json` could not be saved (e.g., newer format version).
    pub(super) fn remove_finished_pipeline(&self, id: &str) -> Result<Option<(Vec<String>, u64)>> {
        let mut map = lock(&self.pipelines);
        let file = self.repo.pipelines_file();
        let _guard = files::lock(&pipelines_lock_file(&file)).ok();
        Self::refresh_pipelines_from_disk(&file, &mut map);
        let Some(pipeline) = map.get(id) else {
            return Ok(None);
        };
        if pipeline.status.is_active() {
            return Err(Error::PipelineConflict(format!(
                "pipeline {id} is still active: stop it before deleting"
            )));
        }
        self.refuse_if_held_elsewhere(pipeline)?;
        let removed = map.remove(id).expect("checked present above");
        let run_ids: Vec<String> = removed.run_ids().map(str::to_owned).collect();
        if !save_pipelines_dropping(&file, &mut map, &[id]) {
            map.insert(removed.id.clone(), removed);
            return Err(Error::PipelineConflict(format!(
                "could not save pipelines.json while deleting {id}"
            )));
        }
        let freed_bytes = remove_pipeline_diffs(&file, &[id]);
        *lock(&self.pipeline_runs_on_disk) = None;
        Ok(Some((run_ids, freed_bytes)))
    }

    /// Refreshes this runner's in-memory pipeline map from `pipelines.json` on disk.
    pub(super) fn refresh_pipelines(&self) {
        let mut map = lock(&self.pipelines);
        let file = self.repo.pipelines_file();
        Self::refresh_pipelines_from_disk(&file, &mut map);
    }

    /// Lists finished pipelines eligible for bulk `Clear Done` without mutating state yet,
    /// returning `(candidates, kept_unapplied)`.
    ///
    /// Never selects active pipelines, pipelines owned by another live Postil window, unsubmitted
    /// completed PR reviews, or pipelines whose worktree still has unapplied or unpushed commits.
    pub(super) fn done_pipeline_candidates(
        &self,
        threads: &HashMap<String, crate::thread::Thread>,
        busy_threads: &HashSet<String>,
        held_elsewhere: &HashSet<String>,
    ) -> (Vec<(String, Vec<String>)>, usize) {
        let mut map = lock(&self.pipelines);
        let file = self.repo.pipelines_file();
        Self::refresh_pipelines_from_disk(&file, &mut map);
        let mut candidates = Vec::new();
        let mut kept_unapplied = 0usize;
        for pipeline in map.values() {
            if pipeline.status.is_active()
                || busy_threads.contains(&pipeline.id)
                || held_elsewhere.contains(&pipeline.id)
                || pipeline
                    .owner_pid
                    .is_some_and(|pid| other_owner_alive(&file, pid))
            {
                continue;
            }
            let unposted_review = pipeline.kind == WorkKind::PullRequest
                && !pipeline.writable_pr
                && pipeline.status == PipelineStatus::Completed
                && pipeline.pr_review_submitted.is_none();
            if unposted_review {
                continue;
            }
            if threads
                .get(&pipeline.id)
                .is_some_and(Self::has_unapplied_or_unpushed)
            {
                kept_unapplied += 1;
                continue;
            }
            let run_ids = pipeline.run_ids().map(str::to_owned).collect();
            candidates.push((pipeline.id.clone(), run_ids));
        }
        (candidates, kept_unapplied)
    }

    /// Atomically drops finished pipelines in `ids` from memory, `pipelines.json`, and their
    /// `.diff` files, returning `(actually_dropped_ids, freed_bytes)`.
    pub(super) fn drop_pipelines(&self, ids: &[String]) -> (Vec<String>, u64) {
        if ids.is_empty() {
            return (Vec::new(), 0);
        }
        let mut map = lock(&self.pipelines);
        let file = self.repo.pipelines_file();
        let _guard = files::lock(&pipelines_lock_file(&file)).ok();
        Self::refresh_pipelines_from_disk(&file, &mut map);
        let mut removed: Vec<PipelineRun> = Vec::new();
        for id in ids {
            let Some(pipeline) = map.get(id) else {
                continue;
            };
            let unposted_review = pipeline.kind == WorkKind::PullRequest
                && !pipeline.writable_pr
                && pipeline.status == PipelineStatus::Completed
                && pipeline.pr_review_submitted.is_none();
            if pipeline.status.is_active()
                || unposted_review
                || pipeline
                    .owner_pid
                    .is_some_and(|pid| other_owner_alive(&file, pid))
            {
                continue;
            }
            if let Some(p) = map.remove(id) {
                removed.push(p);
            }
        }
        if removed.is_empty() {
            return (Vec::new(), 0);
        }
        let dropped_ids: Vec<String> = removed.iter().map(|p| p.id.clone()).collect();
        let dropped_refs: Vec<&str> = dropped_ids.iter().map(String::as_str).collect();
        if !save_pipelines_dropping(&file, &mut map, &dropped_refs) {
            for p in removed {
                map.insert(p.id.clone(), p);
            }
            return (Vec::new(), 0);
        }
        let freed_bytes = remove_pipeline_diffs(&file, &dropped_refs);
        *lock(&self.pipeline_runs_on_disk) = None;
        (dropped_ids, freed_bytes)
    }

    /// The wait [`Runner::discard_pipeline`] runs on its helper thread: polls until thread
    /// `id` is idle, forcing run `run` to end once [`super::FORCE_AFTER`] has passed, and then
    /// discards the thread. Gives up after a minute, leaving the thread for the engineer.
    fn discard_when_idle(&self, id: &str, run: &str) {
        const POLL: std::time::Duration = std::time::Duration::from_millis(100);
        const GIVE_UP: std::time::Duration = std::time::Duration::from_secs(60);
        let started = std::time::Instant::now();
        let mut forced = false;
        while started.elapsed() < GIVE_UP {
            let busy = self
                .slots()
                .by_thread
                .get(id)
                .is_some_and(super::Slot::busy);
            if !busy {
                drop(self.end_thread(id, super::Ending::Discard));
                return;
            }
            if !forced && started.elapsed() > super::FORCE_AFTER {
                // A second Stop past the wait ends an agent that did not stop when asked.
                drop(self.cancel(run));
                forced = true;
            }
            std::thread::sleep(POLL);
        }
    }

    /// Marks any active (`Running` or `AwaitingGate`) pipeline in thread `thread_id` as Stopped.
    pub(crate) fn stop_pipeline(&self, thread_id: &str) {
        self.stop_pipeline_if(thread_id, PipelineStatus::is_active);
    }

    /// Marks a `Running` pipeline in thread `thread_id` as Stopped: a run of the thread was
    /// stopped. One waiting at its Plan Gate keeps waiting, since the run stopped then was a
    /// follow-up the engineer asked, not a stage.
    pub(super) fn stop_running_pipeline(&self, thread_id: &str) {
        self.stop_pipeline_if(thread_id, |status| status == PipelineStatus::Running);
    }

    fn stop_pipeline_if(&self, thread_id: &str, stops: impl Fn(PipelineStatus) -> bool) {
        let mut map = lock(&self.pipelines);
        if let Some(pipeline) = map.get_mut(thread_id)
            && stops(pipeline.status)
        {
            pipeline.stop("stopped by engineer");
            save_pipelines(&self.repo.pipelines_file(), &mut map);
            drop(map);
            self.pipeline_changed();
        }
    }

    /// Called on the ended agent's reader thread after a run finishes; if the run belongs to a
    /// live [`PipelineRun`], parses its structured output and advances to the next stage (or
    /// pauses at the Hard Lane Plan Gate).
    pub(super) fn advance_pipeline(
        self: &Arc<Self>,
        thread_id: &str,
        ended: &Arc<Run>,
        ended_well: bool,
    ) {
        // Not a pipeline's thread: most runs are not, and their reply is not read.
        if !lock(&self.pipelines).contains_key(thread_id) {
            return;
        }
        let (ended_id, reply_text, failure) = {
            let state = ended.state();
            (state.header.id.clone(), state.reply(), state.failure())
        };

        let step = {
            let mut map = lock(&self.pipelines);
            let Some(pipeline) = map
                .get_mut(thread_id)
                .filter(|pipeline| pipeline.status == PipelineStatus::Running)
            else {
                return;
            };
            let current = pipeline.current_stage;
            if pipeline
                .stages
                .get(current)
                .and_then(|s| s.run_id.as_deref())
                != Some(ended_id.as_str())
            {
                return;
            }
            let outcome = if ended_well {
                apply_stage_output(pipeline, current, &ended_id, &reply_text)
            } else {
                // The run's own account when it has one: a read-only stage whose edits were
                // put back says so, and which files.
                pipeline.stages[current].error =
                    Some(failure.unwrap_or_else(|| "stage did not complete cleanly".to_owned()));
                StageOutcome::Failed
            };
            let step = match outcome {
                StageOutcome::Failed => {
                    pipeline.stages[current].status = StageStatus::Failed;
                    pipeline.status = PipelineStatus::Failed;
                    Step::Rest
                }
                StageOutcome::PauseAtGate => {
                    pipeline.stages[current].status = StageStatus::Completed;
                    pipeline.status = PipelineStatus::AwaitingGate;
                    Step::Rest
                }
                StageOutcome::Continue => {
                    pipeline.stages[current].status = StageStatus::Completed;
                    pipeline.move_on(current)
                }
            };
            save_pipelines(&self.repo.pipelines_file(), &mut map);
            step
        };

        match step {
            // A stage that starts tells the page itself.
            Step::Launch(next) => {
                if let Err(error) = self.launch_next_pipeline_stage(thread_id, next, None) {
                    self.fail_unstarted_stage(thread_id, next, &error);
                    self.pipeline_changed();
                }
            }
            Step::Done { read_only } => {
                if read_only {
                    drop(self.end_thread(thread_id, crate::run::Ending::Discard));
                }
                self.pipeline_changed();
            }
            Step::Rest => self.pipeline_changed(),
        }
    }

    fn launch_next_pipeline_stage(
        self: &Arc<Self>,
        thread_id: &str,
        stage_index: usize,
        revision_feedback: Option<&str>,
    ) -> Result<()> {
        let pipeline = self
            .pipeline(thread_id)
            .ok_or_else(|| Error::NoSuchPipeline {
                id: thread_id.to_owned(),
            })?;
        if !awaits_launch(&pipeline, stage_index) {
            return Err(stopped_before_launch(thread_id));
        }
        // A stage awaited is one the pipeline has.
        let stage = &pipeline.stages[stage_index];
        let choice = pipeline
            .stage_choice(stage_index)
            .expect("a stage awaited is one the pipeline has");
        let prompt_text = self.build_stage_prompt(&pipeline, stage_index, revision_feedback);
        let record = self.open_thread(thread_id)?;
        let team_memory = if pipeline.use_memory {
            TeamMemory::On
        } else {
            TeamMemory::Off
        };
        let stage_read_only = stage.read_only;
        let skill_task = Some(skills::for_pipeline_stage(
            pipeline.stage_work(),
            stage.kind,
            stage_read_only,
        ));

        let new = NewRun {
            agent: choice,
            memory: team_memory,
            origin: Origin::Notes,
            conversation: Conversation::Fresh,
            review: None,
            review_recall: None,
            stage_read_only,
            skill_task,
            place: Place::Open(Box::new(record)),
        };

        // Record `stage.run_id` inside `launch`'s content closure (before `start()` spawns the
        // agent thread) so `advance_pipeline` always observes it even if the agent exits rapidly.
        // Checked again there, under the lock: a stop that came in since the check above (the
        // engineer stopping or discarding the pipeline while its stage was launching) refuses
        // the run, so no agent works for a stopped pipeline.
        let mut recorded_run_id: Option<String> = None;
        let launch_result = self.launch(self.slots(), new, |run_id| {
            let owned = run_id.to_owned();
            {
                let mut map = lock(&self.pipelines);
                let Some(stored) = map
                    .get_mut(thread_id)
                    .filter(|stored| awaits_launch(stored, stage_index))
                else {
                    return Err(stopped_before_launch(thread_id));
                };
                let st = &mut stored.stages[stage_index];
                st.run_id = Some(owned.clone());
                if st.kind == StageKind::Implement {
                    stored.implement_run_id = Some(owned.clone());
                }
                save_pipelines(&self.repo.pipelines_file(), &mut map);
            }
            recorded_run_id = Some(owned);
            Ok(Content {
                notes: Vec::new(),
                prompt: Prompt {
                    text: prompt_text,
                    files: Vec::new(),
                },
            })
        });
        if let Err(error) = launch_result {
            if let Some(run_id) = recorded_run_id {
                let mut map = lock(&self.pipelines);
                if let Some(stored) = map.get_mut(thread_id)
                    && let Some(st) = stored.stages.get_mut(stage_index)
                    && st.run_id.as_deref() == Some(run_id.as_str())
                {
                    st.run_id = None;
                    save_pipelines(&self.repo.pipelines_file(), &mut map);
                }
            }
            return Err(error);
        }
        self.pipeline_changed();
        Ok(())
    }

    fn build_stage_prompt(
        &self,
        pipeline: &PipelineRun,
        stage_index: usize,
        revision_feedback: Option<&str>,
    ) -> String {
        let effective_kind = pipeline.stage_work();
        // Only a review's prompts quote the pull request's diff: a writable run's, which
        // implement as an issue's do, never read it from its file.
        let diff = match effective_kind {
            WorkKind::PullRequest => self.pr_diff(pipeline),
            WorkKind::Issue => None,
        };
        let task = pipeline.task_context(diff);
        let mem_block = pipeline.memory_block();
        let stage = &pipeline.stages[stage_index];
        let base = match (effective_kind, stage.kind) {
            (WorkKind::Issue, StageKind::Plan) => lane::plan_prompt(
                &task,
                &mem_block,
                revision_feedback.or(pipeline.revision_feedback.as_deref()),
                pipeline.ci_context.as_deref(),
                pipeline.extra_instructions.as_deref(),
            ),
            (WorkKind::Issue, StageKind::PlanJudge) => lane::plan_judge_prompt(
                &task,
                pipeline.plan_reply.as_deref().unwrap_or(""),
                pipeline.plan.as_ref(),
                &mem_block,
                pipeline.extra_instructions.as_deref(),
            ),
            (WorkKind::Issue, StageKind::Implement) => {
                let accepted = pipeline.accepted_proposal_items();
                lane::issue_implement_prompt(
                    &task,
                    &mem_block,
                    &lane::ImplementInputs {
                        plan: pipeline.plan.as_ref(),
                        accepted_proposals: &accepted,
                        extra_instructions: pipeline.extra_instructions.as_deref(),
                        ci_context: pipeline.ci_context.as_deref(),
                        with_team_memory_hint: pipeline.use_memory,
                    },
                )
            }
            (WorkKind::Issue, StageKind::ReviewPropose) => {
                let work = self.work_for_issue_review(pipeline, mem_block);
                review::propose_prompt(&work)
            }
            (WorkKind::Issue, StageKind::ReviewJudge) => {
                let work = self.work_for_issue_review(pipeline, mem_block);
                review::judge_prompt(&work, &pipeline.findings)
            }
            (WorkKind::PullRequest, StageKind::Plan) => lane::pr_context_prompt(&task, &mem_block),
            (WorkKind::PullRequest, StageKind::ReviewPropose) => {
                lane::pr_review_prompt(&task, &mem_block, pipeline.plan.as_ref())
            }
            (
                WorkKind::PullRequest,
                StageKind::ReviewJudge | StageKind::Implement | StageKind::PlanJudge,
            ) => lane::pr_synthesis_prompt(&task, &mem_block, &pipeline.findings),
        };
        let guidance = standards::RepoGuidance::discover(self.repo.root());
        let role = standards::for_pipeline_stage(effective_kind, stage.kind);
        let with_standards = standards::attach_to_prompt(&base, role, &guidance);
        let (skill_task, access) =
            skills::for_pipeline_stage(effective_kind, stage.kind, stage.read_only);
        skills::apply_to_prompt(&with_standards, &stage.agent, skill_task, access, None)
    }

    fn work_for_issue_review(&self, pipeline: &PipelineRun, memories: MemoryBlock) -> Work {
        // The reviewers read the task, never the implementer's prompt: its instructions to
        // edit and to recall memory are not theirs, and its memory block would come twice.
        let accepted = pipeline.accepted_proposal_items();
        let task = lane::issue_review_task(
            &pipeline.task_context(None),
            &lane::ImplementInputs {
                plan: pipeline.plan.as_ref(),
                accepted_proposals: &accepted,
                extra_instructions: pipeline.extra_instructions.as_deref(),
                ci_context: pipeline.ci_context.as_deref(),
                with_team_memory_hint: false,
            },
        );
        let impl_id = pipeline.implement_run_id.as_deref().unwrap_or(&pipeline.id);
        if let Ok(run) = self.run_by_id(impl_id) {
            let mut work = run.state().work();
            work.prompt = task;
            if work.memories.is_empty() && !memories.is_empty() {
                work.memories = memories;
            }
            return work;
        }
        Work {
            prompt: task,
            reply: String::new(),
            diffs: Vec::new(),
            report: None,
            memories,
        }
    }

    /// Prefilled PR title and body when opening a draft PR from an Issue pipeline thread. The
    /// issue's title and the plan's summary are of any length: the title is cut on one line,
    /// and the body to GitHub's limit, as a thread's notes are.
    pub(super) fn pipeline_pr_text(&self, thread_id: &str) -> Option<(String, String)> {
        let pipeline = self.pipeline(thread_id)?;
        if pipeline.kind != WorkKind::Issue {
            return None;
        }
        let number = format!(" (#{})", pipeline.number);
        let title: String = crate::review::one_line(&pipeline.title)
            .chars()
            .take(super::pull::TITLE_LENGTH.saturating_sub(number.chars().count()))
            .collect();
        let title = format!("{}{number}", title.trim_end());
        let mut body = format!(
            "Closes #{}\n\nImplemented in Postil ({} Lane, thread {}).\n",
            pipeline.number,
            pipeline.lane.label(),
            pipeline.id
        );
        if let Some(plan) = &pipeline.plan {
            body.push_str(&format!("\n### Summary\n{}\n", plan.summary));
        }
        if body.chars().count() > super::pull::BODY_LENGTH {
            let cut: String = body.chars().take(super::pull::BODY_LENGTH).collect();
            // A cut inside the summary's code block would put the line below in it.
            body = crate::notes::closed_fences(&cut).into_owned();
            body.push_str("\n\n(The plan goes on; the rest is in Postil.)");
        }
        Some((title, body))
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::process::Command;

    use super::*;
    use crate::agents::Scanner;
    use crate::memory::Memory;
    use crate::repo::Repo;
    use crate::run::Signals;
    use crate::testing::TempDir;

    /// A pipeline `id` for `kind` #7 in `status`, with a stage of each of `stages`, the first
    /// current, owned by this process.
    fn sample(
        id: &str,
        kind: WorkKind,
        status: PipelineStatus,
        stages: &[StageKind],
    ) -> PipelineRun {
        PipelineRun {
            id: id.to_owned(),
            lane: Lane::Hard,
            kind,
            number: 7,
            title: "Split the slot lock".to_owned(),
            body: "Runs wait on each other.".to_owned(),
            url: String::new(),
            labels: Vec::new(),
            base_branch: None,
            head_branch: None,
            head_oid: None,
            pr_diff: None,
            human_gate: true,
            use_memory: false,
            status,
            current_stage: 0,
            stages: stages
                .iter()
                .enumerate()
                .map(|(index, &kind)| PipelineStageRecord {
                    index,
                    kind,
                    label: format!("stage {index}"),
                    tier: CapabilityTier::Standard,
                    agent: "Fake".to_owned(),
                    model: None,
                    command: "fake".to_owned(),
                    read_only: kind != StageKind::Implement,
                    diverse: false,
                    run_id: None,
                    status: StageStatus::Pending,
                    error: None,
                })
                .collect(),
            plan: None,
            plan_reply: None,
            plan_judge: None,
            accepted_proposals: Vec::new(),
            extra_instructions: None,
            ci_context: None,
            revision_feedback: None,
            findings: Vec::new(),
            memories: Vec::new(),
            implement_run_id: None,
            history_run_ids: Vec::new(),
            pr_review_submitted: None,
            writable_pr: false,
            owner_pid: Some(std::process::id()),
            created_at: 1,
            seen: None,
        }
    }

    /// The Hard Lane's issue stages.
    const HARD: [StageKind; 6] = [
        StageKind::Plan,
        StageKind::PlanJudge,
        StageKind::Implement,
        StageKind::ReviewPropose,
        StageKind::ReviewPropose,
        StageKind::ReviewJudge,
    ];

    /// A pipeline of the Hard Lane waiting at its Plan Gate: plan and judge done.
    fn gated(id: &str) -> PipelineRun {
        let mut pipeline = sample(id, WorkKind::Issue, PipelineStatus::AwaitingGate, &HARD);
        pipeline.current_stage = 1;
        for (index, stage) in pipeline.stages.iter_mut().take(2).enumerate() {
            stage.status = StageStatus::Completed;
            stage.run_id = Some(format!("{id}-{index}"));
        }
        pipeline
    }

    #[test]
    fn a_completed_stage_moves_on_past_a_judge_with_nothing_to_judge() {
        let stages = [
            StageKind::Implement,
            StageKind::ReviewPropose,
            StageKind::ReviewJudge,
        ];
        // The next stage is set running.
        let mut issue = sample("R1", WorkKind::Issue, PipelineStatus::Running, &stages);
        assert_eq!(issue.move_on(0), Step::Launch(1));
        assert_eq!(issue.current_stage, 1);
        assert_eq!(issue.stages[1].status, StageStatus::Running);
        // With no findings, the issue's judge, which fixes them, is skipped: the pipeline ends,
        // and not as one that only read.
        assert_eq!(issue.move_on(1), Step::Done { read_only: false });
        assert_eq!(issue.stages[2].status, StageStatus::Skipped);
        assert_eq!(issue.status, PipelineStatus::Completed);
        // A review's judge concludes it, findings or none, and every stage of it only reads.
        let review = [StageKind::ReviewPropose, StageKind::ReviewJudge];
        let mut pull = sample(
            "R2",
            WorkKind::PullRequest,
            PipelineStatus::Running,
            &review,
        );
        assert_eq!(pull.move_on(0), Step::Launch(1));
        assert_eq!(pull.stages[1].status, StageStatus::Running);
        assert_eq!(pull.move_on(1), Step::Done { read_only: true });
        // A writable pull request's stages are an issue's.
        let mut fix = sample(
            "R3",
            WorkKind::PullRequest,
            PipelineStatus::Running,
            &stages,
        );
        fix.writable_pr = true;
        assert_eq!(fix.move_on(1), Step::Done { read_only: false });
        assert_eq!(fix.stages[2].status, StageStatus::Skipped);
    }

    /// A runner on a new repository in `dir`, with no home folder: every launch fails, as
    /// no thread can be opened or made.
    fn runner(dir: &TempDir) -> Arc<Runner> {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(["init", "--quiet"])
            .status()
            .unwrap();
        assert!(status.success());
        let scanner = Scanner::new(OsString::new);
        Runner::new(
            Arc::new(Repo::open(dir.path()).unwrap()),
            scanner.clone(),
            Memory::new(scanner),
            Signals::quiet(),
            None,
            None,
        )
    }

    /// Lets go of `held`, the owner lock of process `pid` for `file`, and waits until it reads
    /// as gone: a child another test forks meanwhile holds a copy of the lock until it execs.
    fn release(held: fs::File, file: &Path, pid: u32) {
        drop(held);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while other_owner_alive(file, pid) {
            assert!(
                std::time::Instant::now() < deadline,
                "the lock was never let go"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn insert(runner: &Runner, pipeline: PipelineRun) {
        lock(&runner.pipelines).insert(pipeline.id.clone(), pipeline);
    }

    fn reply(json: &str) -> String {
        format!("Done.\n\n```json\n{json}\n```\n")
    }

    const PLAN: &str =
        r#"{"summary":"Split it","steps":[{"path":"src/run.rs","change":"two locks"}]}"#;
    const JUDGED: &str = r#"{"verdict":"approve","proposals":[
        {"id":"P1","title":"a","detail":"a","priority":"must"},
        {"id":"P2","title":"b","detail":"b","priority":"optional"},
        {"id":"P3","title":"c","detail":"c"}]}"#;

    #[test]
    fn a_plan_stage_keeps_its_reply_and_fails_on_a_reply_with_no_plan() {
        let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD);
        let outcome = apply_stage_output(&mut pipeline, 0, "R1", &reply(PLAN));
        assert_eq!(outcome, StageOutcome::Continue);
        assert_eq!(pipeline.plan.as_ref().unwrap().summary, "Split it");
        assert!(pipeline.plan_reply.as_deref().unwrap().contains("Split it"));

        let outcome = apply_stage_output(&mut pipeline, 0, "R1", "I could not plan this.");
        assert_eq!(outcome, StageOutcome::Failed);
        assert!(pipeline.stages[0].error.is_some());
        assert_eq!(
            pipeline.plan_reply.as_deref(),
            Some("I could not plan this.")
        );
    }

    #[test]
    fn a_plan_judge_selects_all_but_optional_proposals_and_pauses_only_with_a_human_gate() {
        let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD);
        let outcome = apply_stage_output(&mut pipeline, 1, "R2", &reply(JUDGED));
        assert_eq!(outcome, StageOutcome::PauseAtGate);
        assert_eq!(pipeline.accepted_proposals, ["P1", "P3"]);
        let accepted: Vec<String> = pipeline
            .accepted_proposal_items()
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(accepted, ["P1", "P3"]);

        pipeline.human_gate = false;
        let outcome = apply_stage_output(&mut pipeline, 1, "R2", &reply(JUDGED));
        assert_eq!(outcome, StageOutcome::Continue);

        let outcome = apply_stage_output(&mut pipeline, 1, "R2", &reply(r#"{"verdict":"maybe"}"#));
        assert_eq!(outcome, StageOutcome::Failed);
        assert!(
            pipeline.stages[1]
                .error
                .as_deref()
                .unwrap()
                .contains("maybe")
        );
    }

    #[test]
    fn an_implement_stage_records_its_run_as_the_implementation() {
        let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD);
        assert!(
            pipeline.accepted_proposal_items().is_empty(),
            "no judge yet"
        );
        let outcome = apply_stage_output(&mut pipeline, 2, "R3", "Changed it.");
        assert_eq!(outcome, StageOutcome::Continue);
        assert_eq!(pipeline.implement_run_id.as_deref(), Some("R3"));
    }

    #[test]
    fn review_proposers_number_findings_across_stages_and_keep_only_known_memories() {
        let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD);
        pipeline.memories = vec![HubMemoryHit {
            id: "mem_1".to_owned(),
            summary: "Never hold a lock across git".to_owned(),
            kind: None,
        }];
        let first = r#"[{"path":"a.rs","line":3,"finding":"holds the lock","memory":"mem_1"}]"#;
        let second = r#"[{"finding":"no test","memory":"mem_unknown"},{"note":"no text"}]"#;
        assert_eq!(
            apply_stage_output(&mut pipeline, 3, "R4", &reply(first)),
            StageOutcome::Continue
        );
        assert_eq!(
            apply_stage_output(&mut pipeline, 4, "R5", &reply(second)),
            StageOutcome::Continue
        );
        let ids: Vec<&str> = pipeline.findings.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(ids, ["F1", "F2"]);
        assert_eq!(pipeline.findings[0].memory.as_deref(), Some("mem_1"));
        assert_eq!(pipeline.findings[1].memory, None);

        let outcome = apply_stage_output(&mut pipeline, 4, "R6", "Nothing to say.");
        assert_eq!(outcome, StageOutcome::Failed);
        assert!(pipeline.stages[4].error.is_some());
        assert_eq!(pipeline.findings.len(), 2, "a failed proposer adds nothing");
    }

    #[test]
    fn a_pr_judge_drops_rejected_findings_and_keeps_the_ones_it_did_not_judge() {
        let stages = [StageKind::ReviewPropose, StageKind::ReviewJudge];
        let found = r#"[{"finding":"one"},{"finding":"two"},{"finding":"three"}]"#;
        let verdicts = "- f1: accepted\n**F2**: rejected - fine\nF9: rejected\n";

        let mut pr = sample(
            "R1",
            WorkKind::PullRequest,
            PipelineStatus::Running,
            &stages,
        );
        apply_stage_output(&mut pr, 0, "R1", &reply(found));
        assert_eq!(
            apply_stage_output(&mut pr, 1, "R2", verdicts),
            StageOutcome::Continue
        );
        let kept: Vec<&str> = pr.findings.iter().map(|f| f.text.as_str()).collect();
        assert_eq!(kept, ["one", "three"]);

        // A judge that judged nothing readable drops nothing.
        apply_stage_output(&mut pr, 1, "R2", "Looks fine to me.");
        assert_eq!(pr.findings.len(), 2);

        // A judge that fixes, of an issue or of a writable PR, filters nothing.
        for (kind, writable) in [(WorkKind::Issue, false), (WorkKind::PullRequest, true)] {
            let mut fixer = sample("R1", kind, PipelineStatus::Running, &stages);
            fixer.writable_pr = writable;
            apply_stage_output(&mut fixer, 0, "R1", &reply(found));
            apply_stage_output(&mut fixer, 1, "R2", verdicts);
            assert_eq!(fixer.findings.len(), 3, "{kind:?}");
        }
    }

    /// Issue #80's judge got a prompt its agent cut short, saw no findings, and changed nothing;
    /// its stage read as completed. A judge of an issue that judged none of its findings fails
    /// the stage, which can then be retried; one that judged any of them completes it.
    #[test]
    fn an_issue_judge_that_judged_no_finding_fails_its_stage() {
        let stages = [StageKind::ReviewPropose, StageKind::ReviewJudge];
        let found = r#"[{"finding":"one"},{"finding":"two"}]"#;
        let judged = |answer: &str| {
            let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &stages);
            apply_stage_output(&mut pipeline, 0, "R1", &reply(found));
            let outcome = apply_stage_output(&mut pipeline, 1, "R2", answer);
            (outcome, pipeline.stages[1].error.clone())
        };

        let (outcome, error) = judged(
            "Blocked: the prompt was truncated, so no findings were delivered. I made no edits.",
        );
        assert_eq!(outcome, StageOutcome::Failed);
        let error = error.unwrap();
        assert!(
            error.starts_with("the judge gave no verdict on any of the 2 findings"),
            "{error}"
        );
        assert!(
            error.ends_with(
                "its reply begins: Blocked: the prompt was truncated, so no findings were \
                 delivered. I made no edits."
            ),
            "{error}"
        );

        // One verdict is enough: the other may be worded in a way not read here. A table or a
        // dash is a verdict too.
        for answer in [
            "Fixed it.\n\n**F2**: accepted - renamed\nF1 was not worth it.",
            "| Finding | Verdict |\n|---|---|\n| F1 | Accepted |\n| F2 | Rejected |",
            "F1 — accepted, renamed it",
            "Finding F2: rejected, it is fine",
        ] {
            assert_eq!(judged(answer).0, StageOutcome::Continue, "{answer}");
        }
        // Another finding's id, or one that only starts with this one's, is no verdict on it.
        assert_eq!(
            judged("F12: accepted\nF3: rejected").0,
            StageOutcome::Failed
        );

        // With nothing to judge there is nothing to miss.
        let mut clean = sample("R1", WorkKind::Issue, PipelineStatus::Running, &stages);
        assert_eq!(
            apply_stage_output(&mut clean, 1, "R2", "Nothing to do."),
            StageOutcome::Continue
        );
    }

    #[test]
    fn a_memory_block_names_each_hit_with_its_kind_or_as_context() {
        let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD);
        assert!(pipeline.memory_block().is_empty());
        pipeline.memories = vec![
            HubMemoryHit {
                id: "mem_1".to_owned(),
                summary: "Locks".to_owned(),
                kind: Some("gotcha".to_owned()),
            },
            HubMemoryHit {
                id: "mem_2".to_owned(),
                summary: "Tests".to_owned(),
                kind: None,
            },
        ];
        let block = pipeline.memory_block();
        assert!(block.contains("mem_1") && block.contains("mem_2"));
        assert!(
            block
                .as_str()
                .contains("mem_1 (gotcha): Locks\n\nmem_2 (context): Tests\n\n")
        );
        assert!(!block.as_str().contains("```"), "{}", block.as_str());
    }

    #[test]
    fn a_saved_pipeline_reads_back_with_everything_it_holds() {
        let dir = TempDir::new("pipeline-round-trip");
        let file = dir.path().join("postil/pipelines.json");
        let mut pipeline = gated("R1");
        apply_stage_output(&mut pipeline, 0, "R1", &reply(PLAN));
        apply_stage_output(&mut pipeline, 1, "R2", &reply(JUDGED));
        apply_stage_output(
            &mut pipeline,
            3,
            "R4",
            &reply(r#"[{"finding":"x","fix":"y"}]"#),
        );
        pipeline.memories = vec![HubMemoryHit {
            id: "mem_1".to_owned(),
            summary: "s".to_owned(),
            kind: Some("decision".to_owned()),
        }];
        pipeline.history_run_ids = vec!["R0".to_owned()];
        pipeline.extra_instructions = Some("Keep it small.".to_owned());
        pipeline.ci_context = Some("```\n- ci / test: FAILURE\n```".to_owned());
        pipeline.pr_review_submitted = Some(PrSubmitted {
            verdict: PrReviewVerdict::RequestChanges,
            comments_count: 2,
            submitted_at: 9,
        });
        let mut map = HashMap::from([(pipeline.id.clone(), pipeline.clone())]);
        save_pipelines(&file, &mut map);

        let loaded = &load_pipelines(&file)["R1"];
        assert_eq!(
            serde_json::to_value(loaded).unwrap(),
            serde_json::to_value(&pipeline).unwrap()
        );
    }

    #[test]
    fn pipeline_diffs_sit_in_a_folder_beside_the_pipelines_file() {
        assert_eq!(
            pipeline_diff_file(Path::new("/g/postil/pipelines.json"), "R4"),
            Path::new("/g/postil/pipelines/R4.diff")
        );
        assert_eq!(
            pipeline_diff_file(Path::new(""), "R4"),
            Path::new("./pipelines/R4.diff")
        );
    }

    /// Writes `pipelines` as the pipelines file `file` holds.
    fn write_file(file: &Path, pipelines: &[PipelineRun]) {
        let json = serde_json::json!({ "version": PIPELINES_VERSION, "pipelines": pipelines });
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, json.to_string()).unwrap();
    }

    /// A pipeline running its Implement stage, owned by process `pid`.
    fn running(id: &str, pid: u32) -> PipelineRun {
        let mut pipeline = sample(id, WorkKind::Issue, PipelineStatus::Running, &HARD);
        pipeline.current_stage = 2;
        pipeline.stages[2].status = StageStatus::Running;
        pipeline.owner_pid = Some(pid);
        pipeline
    }

    #[test]
    fn the_runs_of_a_pipeline_another_window_started_since_the_load_are_kept() {
        let dir = TempDir::new("pipeline-run-ids");
        let runner = runner(&dir);
        insert(&runner, gated("R1"));
        // Started in another window after this one loaded the file.
        let mut theirs = running("R5", std::process::id() + 3);
        theirs.stages[2].run_id = Some("R7".to_owned());
        write_file(&runner.repo.pipelines_file(), &[gated("R1"), theirs]);

        let ids = runner.pipeline_run_ids();
        for id in ["R1", "R1-0", "R1-1", "R5", "R7"] {
            assert!(ids.contains(id), "{id} in {ids:?}");
        }
    }

    #[test]
    fn a_summary_reads_an_interrupted_pipeline_as_stopped_without_writing_the_file() {
        let dir = TempDir::new("pipeline-summary");
        let file = dir.path().join("postil/pipelines.json");
        assert!(read_pipelines_summary(&file).is_empty(), "no file");

        // An owner whose lock is free crashed: its pipeline is interrupted.
        let crashed = std::process::id() + 1;
        write_file(&file, &[running("R1", crashed)]);
        let before = fs::read_to_string(&file).unwrap();
        let summary = read_pipelines_summary(&file);
        assert_eq!(summary[0].status, PipelineStatus::Stopped);
        assert_eq!(summary[0].stages[2].status, StageStatus::Failed);
        assert_eq!(
            summary[0].stages[2].error.as_deref(),
            Some("interrupted when Postil closed")
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), before);

        fs::write(&file, "{ not json").unwrap();
        assert!(read_pipelines_summary(&file).is_empty());
    }

    #[test]
    fn a_load_stops_interrupted_pipelines_on_disk_and_leaves_one_another_owner_runs() {
        let dir = TempDir::new("pipeline-load");
        let file = dir.path().join("postil/pipelines.json");
        let alive = std::process::id() + 2;
        let lock_path = owner_lock_file(&file, alive);
        fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        let held = fs::File::create(&lock_path).unwrap();
        held.try_lock().unwrap();
        let mut unowned = running("R3", 0);
        unowned.owner_pid = None;
        write_file(
            &file,
            &[
                running("R1", std::process::id()),
                running("R2", alive),
                unowned,
            ],
        );

        let loaded = load_pipelines(&file);
        assert_eq!(
            loaded["R1"].status,
            PipelineStatus::Stopped,
            "this process's, before"
        );
        assert_eq!(loaded["R2"].status, PipelineStatus::Running);
        assert_eq!(loaded["R3"].status, PipelineStatus::Stopped);
        let summary = read_pipelines_summary(&file);
        let status = |id: &str| summary.iter().find(|p| p.id == id).unwrap().status;
        assert_eq!(status("R1"), PipelineStatus::Stopped, "saved by the load");
        assert_eq!(status("R2"), PipelineStatus::Running);
        drop(held);
    }

    #[test]
    fn a_save_keeps_the_pipelines_another_process_started_or_runs() {
        let dir = TempDir::new("pipeline-merge");
        let file = dir.path().join("postil/pipelines.json");
        let alive = std::process::id() + 3;
        let lock_path = owner_lock_file(&file, alive);
        fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        let held = fs::File::create(&lock_path).unwrap();
        held.try_lock().unwrap();

        // This process loaded R1 and R2; since then another started R3 and moved R2 on.
        let mut ours = HashMap::new();
        let mine = running("R1", std::process::id());
        let mut stale = running("R2", alive);
        stale.current_stage = 1;
        ours.insert("R1".to_owned(), mine.clone());
        ours.insert("R2".to_owned(), stale.clone());
        let mut moved_on = running("R2", alive);
        moved_on.current_stage = 3;
        let started = running("R3", alive);
        let mut theirs_r1 = running("R1", std::process::id());
        theirs_r1.current_stage = 0;
        write_file(&file, &[theirs_r1, moved_on, started]);

        save_pipelines(&file, &mut ours);
        let saved = read_pipelines_summary(&file);
        let stage = |id: &str| saved.iter().find(|p| p.id == id).unwrap().current_stage;
        assert_eq!(saved.len(), 3, "R3 is not dropped: {saved:?}");
        assert_eq!(
            stage("R1"),
            mine.current_stage,
            "this process's own copy wins"
        );
        assert_eq!(stage("R2"), 3, "the live owner's copy is not rolled back");
        assert_eq!(ours["R2"].current_stage, 3, "and is this map's from now on");

        // Once the other process is gone, a view of R2 taken before it moved R2 on (a map
        // not saved since), still active: the file's, as the owner left it, stays.
        ours.insert("R2".to_owned(), stale);
        release(held, &file, alive);
        save_pipelines(&file, &mut ours);
        let saved = read_pipelines_summary(&file);
        let stage = |id: &str| saved.iter().find(|p| p.id == id).unwrap().current_stage;
        assert_eq!(
            stage("R2"),
            3,
            "a stale view does not undo what its owner did"
        );
        assert_eq!(saved.len(), 3);

        // One this process ended itself (a discard, say) is written as it has it.
        ours.get_mut("R2").unwrap().status = PipelineStatus::Stopped;
        ours.get_mut("R2").unwrap().current_stage = 2;
        save_pipelines(&file, &mut ours);
        let saved = read_pipelines_summary(&file);
        let r2 = saved.iter().find(|p| p.id == "R2").unwrap();
        assert_eq!((r2.status, r2.current_stage), (PipelineStatus::Stopped, 2));

        // One this process owns that this map no longer holds may be another runner's of this
        // process (one closing as the next opens the repository): the save keeps it.
        let mut other_runner = ours.clone();
        ours.remove("R1");
        save_pipelines(&file, &mut ours);
        assert!(read_pipelines_summary(&file).iter().any(|p| p.id == "R1"));
        // Unless the save drops it, as a start that failed does: not put back, and another's
        // new one stays.
        save_pipelines_dropping(&file, &mut ours, &["R1"]);
        let saved = read_pipelines_summary(&file);
        assert!(!saved.iter().any(|p| p.id == "R1"), "{saved:?}");
        assert!(
            saved.iter().any(|p| p.id == "R3"),
            "another's new one stays"
        );
        // And the other runner's later save keeps one this map started meanwhile.
        let mut fresh = sample("R4", WorkKind::Issue, PipelineStatus::Running, &HARD);
        fresh.owner_pid = Some(std::process::id());
        ours.insert("R4".to_owned(), fresh);
        save_pipelines(&file, &mut ours);
        other_runner.remove("R1");
        save_pipelines(&file, &mut other_runner);
        assert!(read_pipelines_summary(&file).iter().any(|p| p.id == "R4"));
    }

    /// A pipeline another live window runs, finished there since this map was loaded, is
    /// taken as finished here too once a save reads the file: not left running in this map's
    /// checks until the project reopens. Its diff, not in the file, is kept.
    #[test]
    fn a_save_takes_in_what_another_window_made_of_its_pipelines() {
        let dir = TempDir::new("pipeline-adopt-theirs");
        let file = dir.path().join("postil/pipelines.json");
        let alive = std::process::id() + 6;
        let lock_path = owner_lock_file(&file, alive);
        fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        let held = fs::File::create(&lock_path).unwrap();
        held.try_lock().unwrap();
        let mut running = sample("R1", WorkKind::PullRequest, PipelineStatus::Running, &HARD);
        running.owner_pid = Some(alive);
        let mut done = running.clone();
        done.status = PipelineStatus::Completed;
        write_file(&file, &[done]);
        running.pr_diff = Some(Arc::from("diff --git a/x b/x\n"));
        let mut map = HashMap::from([("R1".to_owned(), running)]);

        save_pipelines(&file, &mut map);
        assert_eq!(map["R1"].status, PipelineStatus::Completed);
        assert_eq!(map["R1"].pr_diff.as_deref(), Some("diff --git a/x b/x\n"));
        assert_eq!(
            read_pipelines_summary(&file)[0].status,
            PipelineStatus::Completed
        );
        drop(held);
    }

    /// Another window's probe holds the owner lock only as it looks: a claim made meanwhile
    /// asks again rather than give up and own pipelines with no lock to show for it.
    #[test]
    fn the_owner_lock_is_asked_for_again_while_a_probe_holds_it() {
        let dir = TempDir::new("pipeline-owner-probe");
        let file = dir.path().join("postil").join("pipelines.json");
        let path = owner_lock_file(&file, std::process::id());
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let probe = fs::File::create(&path).unwrap();
        probe.try_lock().unwrap();
        let looking = std::thread::spawn(move || {
            std::thread::sleep(OWNER_LOCK_RETRY * 2);
            drop(probe);
        });
        let held = hold_owner_lock(&file);
        looking.join().unwrap();
        assert!(held.is_ok(), "taken once the probe let it go");
        drop(held);
        assert!(!path.exists());
    }

    /// An owner lock whose folder cannot be made (a file in its way here; too many files open,
    /// or a full disk, elsewhere) may be had later: the start is refused, not run without it,
    /// and the claim is asked for again next time.
    #[test]
    fn a_claim_whose_lock_cannot_be_opened_is_refused() {
        let dir = TempDir::new("pipeline-owner-io");
        let runner = runner(&dir);
        let owners = owner_lock_file(&runner.repo.pipelines_file(), 1);
        let owners = owners.parent().unwrap();
        fs::create_dir_all(owners.parent().unwrap()).unwrap();
        fs::write(owners, "a file where the folder goes").unwrap();
        assert_eq!(
            hold_owner_lock(&runner.repo.pipelines_file()).err(),
            Some(OwnerLockFailure::Io)
        );
        assert!(matches!(
            runner.claim_owner(),
            Err(Error::PipelineConflict(why)) if why.contains(".git/postil/owners")
        ));
        assert!(lock(&runner.owner).is_none(), "asked for again next time");
        fs::remove_file(owners).unwrap();
        assert_eq!(runner.claim_owner().unwrap(), std::process::id());
        assert!(lock(&runner.owner).is_some());
    }

    /// Two runners of one process on one repository (one closed but not yet dropped, and the
    /// one opened after it) share the owner lock rather than find each other's in the way; a
    /// lock that could not be taken is asked for again; and the lock goes with its last holder.
    #[test]
    fn runners_of_one_process_share_the_owner_lock_and_a_failed_claim_is_retried() {
        let dir = TempDir::new("pipeline-owner-shared");
        let first = runner(&dir);
        let file = first.repo.pipelines_file();
        let path = owner_lock_file(&file, std::process::id());
        let held = |runner: &Runner| lock(&runner.owner).clone();

        // Something else holds the lock file: the claim fails, and is not given up on.
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let blocker = fs::File::create(&path).unwrap();
        blocker.try_lock().unwrap();
        // Refused, rather than a pid stamped that other windows would read as gone.
        assert!(matches!(first.claim_owner(), Err(Error::PipelineOwnerBusy)));
        assert!(held(&first).is_none());
        drop(blocker);
        // A child another test forks meanwhile may hold the dropped lock until it execs, so
        // the claim is asked for again, as the runner itself does, until it is free.
        for _ in 0..100 {
            if first.claim_owner().is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(held(&first).is_some(), "asked for again once free");

        let second = Runner::new(
            Arc::clone(&first.repo),
            Scanner::new(OsString::new),
            Memory::new(Scanner::new(OsString::new)),
            Signals::quiet(),
            None,
            None,
        );
        second.claim_owner().unwrap();
        assert!(Arc::ptr_eq(&held(&first).unwrap(), &held(&second).unwrap()));
        drop(first);
        assert!(path.exists(), "the second runner still holds it");
        drop(second);
        assert!(!path.exists(), "gone with its last holder");
    }

    #[test]
    fn a_pipeline_another_live_process_owns_is_acted_on_there_only() {
        let dir = TempDir::new("pipeline-held-elsewhere");
        let runner = runner(&dir);
        let file = runner.repo.pipelines_file();
        let alive = std::process::id() + 5;
        let lock_path = owner_lock_file(&file, alive);
        fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        let held = fs::File::create(&lock_path).unwrap();
        held.try_lock().unwrap();
        let mut gate = sample("R1", WorkKind::Issue, PipelineStatus::AwaitingGate, &HARD);
        gate.owner_pid = Some(alive);
        insert(&runner, gate);
        let mut failed = sample("R2", WorkKind::Issue, PipelineStatus::Failed, &HARD);
        failed.owner_pid = Some(alive);
        insert(&runner, failed);
        let mut review = sample(
            "R3",
            WorkKind::PullRequest,
            PipelineStatus::Completed,
            &HARD,
        );
        review.owner_pid = Some(alive);
        insert(&runner, review);

        let errors = [
            runner
                .approve_pipeline_gate(ApproveGateRequest {
                    pipeline: "R1".to_owned(),
                    accepted_proposals: Vec::new(),
                    extra_instructions: None,
                })
                .unwrap_err(),
            runner
                .revise_pipeline_gate(&ReviseGateRequest {
                    pipeline: "R1".to_owned(),
                    feedback: "more".to_owned(),
                })
                .unwrap_err(),
            runner.retry_pipeline("R2").unwrap_err(),
            runner.discard_pipeline("R1").unwrap_err(),
            // Refused before anything goes to GitHub: that window keeps the review's record.
            runner
                .submit_pr_review(&SubmitPrReviewRequest {
                    pipeline: Some("R3".to_owned()),
                    number: 7,
                    verdict: PrReviewVerdict::Comment,
                    body: "Looks fine.".to_owned(),
                    comments: Vec::new(),
                    last_submitted_at: None,
                })
                .unwrap_err(),
        ];
        for error in errors {
            assert!(
                matches!(&error, Error::PipelineConflict(m) if m.contains("another Postil window")),
                "{error}"
            );
        }
        assert_eq!(
            runner.pipeline("R1").unwrap().status,
            PipelineStatus::AwaitingGate
        );
        drop(held);
    }

    #[test]
    fn a_finished_pipeline_another_window_moved_on_is_not_put_back_by_a_stale_copy() {
        let dir = TempDir::new("pipeline-stale-finished");
        let file = dir.path().join("postil/pipelines.json");
        // Failed, its owner gone: both windows load it.
        let mut failed = running("R1", std::process::id() + 5);
        failed.status = PipelineStatus::Failed;
        write_file(&file, &[failed.clone(), gated("R2")]);
        let mut map = load_pipelines(&file);

        // The other window retried it, finished it, sent its review, and quit.
        let mut done = failed.clone();
        done.status = PipelineStatus::Completed;
        done.pr_review_submitted = Some(PrSubmitted {
            verdict: github::PrReviewVerdict::Approve,
            comments_count: 0,
            submitted_at: 9,
        });
        write_file(&file, &[done, gated("R2")]);

        // This window saves a change of its own, to another pipeline.
        map.get_mut("R2").unwrap().status = PipelineStatus::Stopped;
        assert!(save_pipelines(&file, &mut map));
        let summary = read_pipelines_summary(&file);
        let r1 = summary.iter().find(|p| p.id == "R1").unwrap();
        assert_eq!(r1.status, PipelineStatus::Completed);
        assert!(r1.pr_review_submitted.is_some());
        assert_eq!(map["R1"].status, PipelineStatus::Completed);
        let r2 = summary.iter().find(|p| p.id == "R2").unwrap();
        assert_eq!(r2.status, PipelineStatus::Stopped, "its own change is kept");

        // A change this window makes to a copy the file still holds as it saw it is kept.
        map.get_mut("R1").unwrap().status = PipelineStatus::Stopped;
        assert!(save_pipelines(&file, &mut map));
        let summary = read_pipelines_summary(&file);
        let r1 = summary.iter().find(|p| p.id == "R1").unwrap();
        assert_eq!(r1.status, PipelineStatus::Stopped);
    }

    /// A pipeline between two stages holds no run, but its next stage starts in its thread
    /// with no request: the thread is not ended, forgotten or evicted meanwhile.
    #[test]
    fn a_running_pipeline_s_thread_counts_as_busy_between_its_stages() {
        let dir = TempDir::new("pipeline-thread-busy");
        let runner = runner(&dir);
        insert(
            &runner,
            sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD),
        );
        insert(
            &runner,
            sample("R2", WorkKind::Issue, PipelineStatus::AwaitingGate, &HARD),
        );
        assert!(runner.runs_pipeline_in("R1"));
        assert!(
            !runner.runs_pipeline_in("R2"),
            "a gate starts nothing unasked"
        );
        assert!(!runner.runs_pipeline_in("R3"));
        // What ending, forgetting and evicting a thread ask.
        assert!(runner.thread_busy("R1"));
        assert!(!runner.thread_busy("R2"));
        // And pull request work, which holds the thread's lock: the next stage would find it
        // held, and fail as if another window ran in the thread.
        assert!(matches!(
            runner.merge_pull_request("R1", crate::github::MergeMethod::Squash, false),
            Err(Error::TurnRunning)
        ));
    }

    /// Another window posted the review after this one read the file, and quit: posting from a
    /// page that showed it unposted is refused, and one that showed that posting goes on.
    #[test]
    fn a_review_another_window_posted_since_the_page_showed_it_is_not_posted_again_unseen() {
        let dir = TempDir::new("pipeline-posted-elsewhere");
        let runner = runner(&dir);
        let file = runner.repo.pipelines_file();
        let mut review = sample("R1", WorkKind::PullRequest, PipelineStatus::Completed, &[]);
        review.owner_pid = Some(std::process::id() + 6);
        write_file(&file, std::slice::from_ref(&review));
        for (_, pipeline) in load_pipelines(&file) {
            insert(&runner, pipeline);
        }
        review.pr_review_submitted = Some(PrSubmitted {
            verdict: github::PrReviewVerdict::Approve,
            comments_count: 0,
            submitted_at: 9,
        });
        write_file(&file, &[review]);

        let submit = |last_submitted_at| {
            runner.submit_pr_review(&SubmitPrReviewRequest {
                pipeline: Some("R1".to_owned()),
                number: 7,
                verdict: PrReviewVerdict::Comment,
                body: String::new(),
                comments: Vec::new(),
                last_submitted_at,
            })
        };
        let error = submit(None).unwrap_err();
        assert!(
            matches!(&error, Error::PipelineConflict(m) if m.contains("posted since this page")),
            "{error}"
        );
        // Shown posted, it may be posted again: it goes on as far as looking for gh.
        let error = submit(Some(9)).unwrap_err();
        assert!(matches!(error, Error::NoGh), "{error}");
    }

    /// Another window moved this window's stale copies on (approved the gate, retried the failure),
    /// ran them and finished them, and quit: a gate action here reads the file's copy, refuses, and
    /// writes nothing back.
    #[test]
    fn a_gate_action_on_a_stale_copy_checks_the_file_s_copy_first() {
        let dir = TempDir::new("pipeline-stale-gate");
        let runner = runner(&dir);
        let file = runner.repo.pipelines_file();
        let gone = std::process::id() + 6;
        let mut gate = gated("R1");
        gate.owner_pid = Some(gone);
        let mut failed = running("R2", gone);
        failed.status = PipelineStatus::Failed;
        write_file(&file, &[gate.clone(), failed.clone()]);
        for (_, pipeline) in load_pipelines(&file) {
            insert(&runner, pipeline);
        }

        let mut done = gate;
        done.status = PipelineStatus::Completed;
        let mut retried = failed;
        retried.status = PipelineStatus::Completed;
        write_file(&file, &[done, retried]);

        let errors = [
            runner
                .approve_pipeline_gate(ApproveGateRequest {
                    pipeline: "R1".to_owned(),
                    accepted_proposals: Vec::new(),
                    extra_instructions: None,
                })
                .unwrap_err(),
            runner
                .revise_pipeline_gate(&ReviseGateRequest {
                    pipeline: "R1".to_owned(),
                    feedback: "more".to_owned(),
                })
                .unwrap_err(),
            runner.retry_pipeline("R2").unwrap_err(),
        ];
        for error in errors {
            assert!(matches!(error, Error::PipelineConflict(_)), "{error}");
        }
        // A discard of a finished pipeline drops its thread and keeps it finished.
        runner.discard_pipeline("R1").unwrap();
        for id in ["R1", "R2"] {
            let kept = runner.pipeline(id).unwrap();
            assert_eq!(kept.status, PipelineStatus::Completed);
            // Each its own copy from the file, not another's.
            assert_eq!(kept.id, id);
        }
        let saved = read_pipelines_summary(&file);
        assert!(saved.iter().all(|p| p.status == PipelineStatus::Completed));
    }

    #[test]
    fn a_gate_another_live_process_holds_is_not_discarded_from_here() {
        let dir = TempDir::new("pipeline-discard-elsewhere");
        let file = dir.path().join("postil/pipelines.json");
        let alive = std::process::id() + 4;
        let lock_path = owner_lock_file(&file, alive);
        fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        let held = fs::File::create(&lock_path).unwrap();
        held.try_lock().unwrap();
        let mut gate = sample("R1", WorkKind::Issue, PipelineStatus::AwaitingGate, &HARD);
        gate.owner_pid = Some(alive);
        write_file(&file, &[gate]);

        let error = discard_persisted_gate(&file, "R1").unwrap_err();
        assert!(
            matches!(&error, Error::PipelineConflict(m) if m.contains("another Postil window")),
            "{error}"
        );
        assert_eq!(
            read_pipelines_summary(&file)[0].status,
            PipelineStatus::AwaitingGate
        );
        // Once that process is gone, the gate is this one's to discard.
        release(held, &file, alive);
        discard_persisted_gate(&file, "R1").unwrap();
        assert_eq!(
            read_pipelines_summary(&file)[0].status,
            PipelineStatus::Stopped
        );
    }

    #[test]
    fn a_save_keeps_every_active_pipeline_and_the_newest_finished_ones() {
        let dir = TempDir::new("pipeline-retention");
        let file = dir.path().join("postil/pipelines.json");
        let mut map = HashMap::new();
        let total = MAX_FINISHED_PIPELINES + 2;
        for n in 0..total {
            let id = format!("R{n}");
            let mut done = sample(&id, WorkKind::PullRequest, PipelineStatus::Completed, &[]);
            done.created_at = 100 + n as u64;
            done.pr_diff = Some(Arc::from("diff --git a/x b/x\n"));
            done.pr_review_submitted = Some(PrSubmitted {
                verdict: PrReviewVerdict::Comment,
                comments_count: 0,
                submitted_at: 1,
            });
            map.insert(id, done);
        }
        // The oldest of all, but active: kept whatever its age.
        let mut gate = sample("R999", WorkKind::Issue, PipelineStatus::AwaitingGate, &HARD);
        gate.created_at = 1;
        map.insert("R999".to_owned(), gate);

        save_pipelines(&file, &mut map);
        let saved = read_pipelines_summary(&file);
        assert_eq!(saved.len(), MAX_FINISHED_PIPELINES + 1);
        assert!(saved.iter().any(|p| p.id == "R999"));
        for gone in ["R0", "R1"] {
            assert!(
                saved.iter().all(|p| p.id != gone),
                "{gone} is the oldest finished"
            );
            assert!(
                !pipeline_diff_file(&file, gone).exists(),
                "{gone}'s diff goes too"
            );
        }
        assert!(pipeline_diff_file(&file, "R2").exists());
        // Dropped from memory too, so no later save writes their diffs to remove them again.
        assert!(!map.contains_key("R0") && !map.contains_key("R1"));
        assert_eq!(map.len(), MAX_FINISHED_PIPELINES + 1);
    }

    /// Each pull request's newest review not yet posted is kept beside the cap, however old:
    /// its findings would go unread. An older one of the same pull request is not.
    #[test]
    fn a_save_keeps_each_pull_request_s_newest_review_not_yet_posted() {
        let dir = TempDir::new("pipeline-retention-unposted");
        let file = dir.path().join("postil/pipelines.json");
        let mut map = HashMap::new();
        let review = |id: &str, number: u64, created_at: u64, posted: bool| {
            let mut done = sample(id, WorkKind::PullRequest, PipelineStatus::Completed, &[]);
            done.number = number;
            done.created_at = created_at;
            done.pr_review_submitted = posted.then_some(PrSubmitted {
                verdict: PrReviewVerdict::Comment,
                comments_count: 0,
                submitted_at: 1,
            });
            done
        };
        // The oldest: PR #40's review, unposted, and an older one of PR #41 under a newer.
        map.insert("U40".to_owned(), review("U40", 40, 1, false));
        map.insert("U41-old".to_owned(), review("U41-old", 41, 2, false));
        map.insert("U41".to_owned(), review("U41", 41, 3, false));
        for n in 0..MAX_FINISHED_PIPELINES {
            let id = format!("P{n}");
            map.insert(
                id.clone(),
                review(&id, 1000 + n as u64, 100 + n as u64, true),
            );
        }

        save_pipelines(&file, &mut map);
        let saved: HashSet<String> = read_pipelines_summary(&file)
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert!(saved.contains("U40") && saved.contains("U41"), "kept");
        assert!(!saved.contains("U41-old"), "superseded, and past the cap");
        assert_eq!(saved.len(), MAX_FINISHED_PIPELINES + 2);
    }

    #[test]
    fn a_file_from_a_newer_postil_is_neither_read_nor_written_over() {
        let dir = TempDir::new("pipeline-newer");
        let file = dir.path().join("postil/pipelines.json");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        let newer = format!(
            "{{\"version\": {}, \"pipelines\": [], \"more\": 1}}",
            PIPELINES_VERSION + 1
        );
        fs::write(&file, &newer).unwrap();
        assert!(load_pipelines(&file).is_empty());
        assert!(read_pipelines_summary(&file).is_empty());
        let mut map = HashMap::from([("R1".to_owned(), gated("R1"))]);
        save_pipelines(&file, &mut map);
        assert_eq!(fs::read_to_string(&file).unwrap(), newer);
        let error = discard_persisted_gate(&file, "R1").unwrap_err();
        assert!(
            matches!(&error, Error::PipelineConflict(why) if why.contains("newer Postil")),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), newer);
    }

    #[test]
    fn discarding_a_persisted_gate_stops_it_and_refuses_any_other_pipeline() {
        let dir = TempDir::new("pipeline-discard");
        let file = dir.path().join("postil/pipelines.json");
        let mut done = gated("R2");
        done.status = PipelineStatus::Completed;
        write_file(&file, &[gated("R1"), done]);

        discard_persisted_gate(&file, "R1").unwrap();
        let summary = read_pipelines_summary(&file);
        let r1 = summary.iter().find(|p| p.id == "R1").unwrap();
        assert_eq!(r1.status, PipelineStatus::Stopped);
        for id in ["R1", "R2", "R9"] {
            let error = discard_persisted_gate(&file, id).unwrap_err();
            assert!(
                matches!(
                    error,
                    Error::PipelineConflict(_) | Error::NoSuchPipeline { .. }
                ),
                "{id}: {error}"
            );
        }
    }

    #[test]
    fn gate_and_retry_requests_for_a_missing_or_misplaced_pipeline_are_refused() {
        let dir = TempDir::new("pipeline-refusals");
        let runner = runner(&dir);
        insert(&runner, running("R1", std::process::id()));
        let mut empty = gated("R2");
        empty.stages.clear();
        insert(&runner, empty);
        let mut empty_failed = gated("R3");
        empty_failed.stages.clear();
        empty_failed.status = PipelineStatus::Failed;
        insert(&runner, empty_failed);

        let approve = |id: &str| ApproveGateRequest {
            pipeline: id.to_owned(),
            accepted_proposals: Vec::new(),
            extra_instructions: None,
        };
        let revise = |id: &str, feedback: &str| ReviseGateRequest {
            pipeline: id.to_owned(),
            feedback: feedback.to_owned(),
        };
        let errors = [
            runner.approve_pipeline_gate(approve("R9")).unwrap_err(),
            runner.approve_pipeline_gate(approve("R1")).unwrap_err(),
            runner.approve_pipeline_gate(approve("R2")).unwrap_err(),
            runner
                .revise_pipeline_gate(&revise("R2", "  "))
                .unwrap_err(),
            runner
                .revise_pipeline_gate(&revise("R9", "more"))
                .unwrap_err(),
            runner
                .revise_pipeline_gate(&revise("R1", "more"))
                .unwrap_err(),
            runner
                .revise_pipeline_gate(&revise("R2", "more"))
                .unwrap_err(),
            runner.retry_pipeline("R9").unwrap_err(),
            runner.retry_pipeline("R1").unwrap_err(),
            runner.retry_pipeline("R3").unwrap_err(),
        ];
        for error in errors {
            let unknown = error.to_string().contains("\"R9\"");
            if unknown {
                assert!(matches!(error, Error::NoSuchPipeline { .. }), "{error}");
            } else {
                assert!(
                    matches!(
                        error,
                        Error::BadRequest(_)
                            | Error::PipelineConflict(_)
                            | Error::PipelineActive(_)
                    ),
                    "{error}"
                );
            }
        }
        assert_eq!(
            runner.pipeline("R1").unwrap().status,
            PipelineStatus::Running
        );
        assert_eq!(
            runner.pipeline("R2").unwrap().status,
            PipelineStatus::AwaitingGate
        );
    }

    #[test]
    fn approving_a_gate_with_no_stage_after_it_completes_the_pipeline() {
        let dir = TempDir::new("pipeline-approve-last");
        let runner = runner(&dir);
        let mut pipeline = gated("R1");
        pipeline.stages.truncate(2);
        insert(&runner, pipeline);
        let approved = runner
            .approve_pipeline_gate(ApproveGateRequest {
                pipeline: "R1".to_owned(),
                accepted_proposals: vec!["P1".to_owned()],
                extra_instructions: Some("small".to_owned()),
            })
            .unwrap();
        assert_eq!(approved.status, PipelineStatus::Completed);
        assert_eq!(approved.accepted_proposals, ["P1"]);
        let saved = read_pipelines_summary(&runner.repo.pipelines_file());
        assert_eq!(saved[0].status, PipelineStatus::Completed);
    }

    #[test]
    fn a_gate_or_failure_whose_next_stage_cannot_start_is_put_back_as_it_was() {
        let dir = TempDir::new("pipeline-put-back");
        let runner = runner(&dir);
        insert(&runner, gated("R1"));
        let mut failed = running("R2", std::process::id());
        failed.status = PipelineStatus::Failed;
        failed.stages[2].status = StageStatus::Failed;
        failed.stages[2].run_id = Some("R3".to_owned());
        failed.stages[2].error = Some("stage did not complete cleanly".to_owned());
        insert(&runner, failed);
        let before = |id: &str| serde_json::to_value(runner.pipeline(id).unwrap()).unwrap();
        let (gate, retried) = (before("R1"), before("R2"));

        // No home folder: the thread cannot be opened, so no stage starts.
        runner
            .approve_pipeline_gate(ApproveGateRequest {
                pipeline: "R1".to_owned(),
                accepted_proposals: Vec::new(),
                extra_instructions: Some("x".to_owned()),
            })
            .unwrap_err();
        assert_eq!(before("R1"), gate);
        runner
            .revise_pipeline_gate(&ReviseGateRequest {
                pipeline: "R1".to_owned(),
                feedback: "Smaller steps.".to_owned(),
            })
            .unwrap_err();
        assert_eq!(before("R1"), gate);
        runner.retry_pipeline("R2").unwrap_err();
        assert_eq!(before("R2"), retried);
        let saved = read_pipelines_summary(&runner.repo.pipelines_file());
        let status = |id: &str| saved.iter().find(|p| p.id == id).unwrap().status;
        assert_eq!(status("R1"), PipelineStatus::AwaitingGate);
        assert_eq!(status("R2"), PipelineStatus::Failed);
    }

    #[test]
    fn a_stop_while_a_stage_launches_outlasts_the_launch_failing() {
        let dir = TempDir::new("pipeline-stop-race");
        let runner = runner(&dir);
        // The engineer approved the gate, which moved the pipeline to stage 2, then stopped it
        // before that stage's run was recorded.
        let prior = gated("R1");
        let mut stopped = prior.clone();
        stopped.current_stage = 2;
        stopped.status = PipelineStatus::Stopped;
        stopped.stages[2].status = StageStatus::Failed;
        stopped.stages[2].error = Some("stopped by engineer".to_owned());
        insert(&runner, stopped);

        let error = runner
            .launch_next_pipeline_stage("R1", 2, None)
            .unwrap_err();
        assert!(error.to_string().contains("was stopped"), "{error}");
        runner.undo_failed_launch(prior.clone(), 2);
        runner.fail_unstarted_stage("R1", 2, &error);
        let after = runner.pipeline("R1").unwrap();
        assert_eq!(after.status, PipelineStatus::Stopped);
        assert_eq!(
            after.stages[2].error.as_deref(),
            Some("stopped by engineer")
        );

        // Still waiting for that stage, with no run: the launch's failure is the latest word.
        let mut waiting = prior.clone();
        waiting.current_stage = 2;
        waiting.status = PipelineStatus::Running;
        insert(&runner, waiting.clone());
        runner.fail_unstarted_stage("R1", 2, &Error::NoCommit);
        let failed = runner.pipeline("R1").unwrap();
        assert_eq!(failed.status, PipelineStatus::Failed);
        assert_eq!(failed.stages[2].status, StageStatus::Failed);
        insert(&runner, waiting.clone());
        runner.undo_failed_launch(prior.clone(), 2);
        assert_eq!(
            runner.pipeline("R1").unwrap().status,
            PipelineStatus::AwaitingGate
        );

        // A run recorded for the stage is not undone.
        waiting.stages[2].run_id = Some("R5".to_owned());
        insert(&runner, waiting);
        runner.undo_failed_launch(prior, 2);
        assert_eq!(
            runner.pipeline("R1").unwrap().status,
            PipelineStatus::Running
        );
        // A pipeline gone meanwhile is left gone.
        runner.undo_failed_launch(gated("R9"), 2);
        runner.fail_unstarted_stage("R9", 2, &Error::NoCommit);
        assert!(runner.pipeline("R9").is_none());
        let error = runner
            .launch_next_pipeline_stage("R9", 0, None)
            .unwrap_err();
        assert!(matches!(error, Error::NoSuchPipeline { .. }), "{error}");
    }

    #[test]
    fn retry_is_refused_while_another_pipeline_holds_the_same_issue() {
        let dir = TempDir::new("pipeline-retry-held");
        let runner = runner(&dir);
        let mut old = running("R1", std::process::id());
        old.status = PipelineStatus::Failed;
        insert(&runner, old);
        insert(&runner, gated("R5"));
        let error = runner.retry_pipeline("R1").unwrap_err();
        assert!(error.to_string().contains("R5"), "{error}");

        // One for the same number of the other kind holds nothing; one starting does.
        lock(&runner.pipelines).get_mut("R5").unwrap().kind = WorkKind::PullRequest;
        lock(&runner.starting_pipelines).insert((WorkKind::Issue, 7));
        let error = runner.retry_pipeline("R1").unwrap_err();
        assert!(error.to_string().contains("already starting"), "{error}");
        assert_eq!(
            runner.pipeline("R1").unwrap().status,
            PipelineStatus::Failed
        );
    }

    #[test]
    fn a_pipeline_another_window_started_for_the_issue_refuses_a_retry_here() {
        let dir = TempDir::new("pipeline-retry-file");
        let runner = runner(&dir);
        let mut old = running("R1", std::process::id());
        old.status = PipelineStatus::Failed;
        old.owner_pid = None;
        insert(&runner, old.clone());
        // Another window, still open, started R5 for the same issue after this one loaded.
        let alive = std::process::id() + 6;
        let lock_path = owner_lock_file(&runner.repo.pipelines_file(), alive);
        fs::create_dir_all(lock_path.parent().unwrap()).unwrap();
        let held = fs::File::create(&lock_path).unwrap();
        held.try_lock().unwrap();
        write_file(&runner.repo.pipelines_file(), &[old, running("R5", alive)]);

        let error = runner.retry_pipeline("R1").unwrap_err();
        assert!(
            matches!(&error, Error::PipelineActive(why) if why.contains("R5")),
            "{error}"
        );
        release(held, &runner.repo.pipelines_file(), alive);
    }

    #[test]
    fn retry_is_not_held_up_by_a_pipeline_of_another_issue() {
        let dir = TempDir::new("pipeline-retry-other");
        let runner = runner(&dir);
        let mut old = running("R1", std::process::id());
        old.status = PipelineStatus::Failed;
        old.owner_pid = None;
        insert(&runner, old);
        let mut other = gated("R5");
        other.number = 8;
        insert(&runner, other);

        // It gets as far as launching, which fails here (the fixture's run has no thread) and
        // is undone.
        let retried = runner.retry_pipeline("R1");
        assert!(
            matches!(&retried, Err(Error::BadRequest(why)) if why.contains("send its notes again")),
            "{retried:?}"
        );
        assert_eq!(
            runner.pipeline("R1").unwrap().status,
            PipelineStatus::Failed
        );
        assert_eq!(runner.claim_owner().unwrap(), std::process::id());
    }

    #[test]
    fn a_stage_past_the_last_is_never_awaited() {
        let pipeline = running("R1", std::process::id());
        let last = pipeline.stages.len() - 1;
        let at = |stage: usize| {
            let mut p = pipeline.clone();
            p.current_stage = stage;
            awaits_launch(&p, stage)
        };
        assert!(at(last));
        assert!(!at(pipeline.stages.len()));
        let mut stopped = pipeline.clone();
        stopped.status = PipelineStatus::Stopped;
        assert!(!awaits_launch(&stopped, stopped.current_stage));
        assert!(!awaits_launch(&pipeline, pipeline.current_stage + 1));
    }

    #[test]
    fn only_a_pipeline_under_way_in_this_process_is_active() {
        let dir = TempDir::new("pipeline-active");
        let runner = runner(&dir);
        insert(
            &runner,
            sample("R1", WorkKind::Issue, PipelineStatus::Completed, &HARD[..1]),
        );
        insert(&runner, running("R2", std::process::id() + 3));
        assert!(
            !runner.has_active_pipeline(),
            "one done, one another process's"
        );
        insert(&runner, gated("R3"));
        assert!(runner.has_active_pipeline(), "a gate waiting here");
    }

    #[test]
    fn closing_stops_only_the_pipelines_this_process_runs() {
        let dir = TempDir::new("pipeline-close");
        let runner = runner(&dir);
        let other = std::process::id() + 3;
        insert(&runner, running("R2", other));
        insert(&runner, gated("R3"));
        assert!(
            !runner.has_running_pipeline(),
            "another process's runs there"
        );
        runner.stop_all_pipelines();
        assert_eq!(
            runner.pipeline("R2").unwrap().status,
            PipelineStatus::Running
        );
        assert!(
            !runner.repo.pipelines_file().exists(),
            "nothing changed, nothing written"
        );

        insert(&runner, running("R1", std::process::id()));
        assert!(runner.has_running_pipeline());
        runner.stop_all_pipelines();
        let mine = runner.pipeline("R1").unwrap();
        assert_eq!(mine.status, PipelineStatus::Stopped);
        assert_eq!(
            mine.stages[2].error.as_deref(),
            Some("stopped: Postil closed the project")
        );
        assert_eq!(
            runner.pipeline("R2").unwrap().status,
            PipelineStatus::Running
        );
        assert_eq!(
            runner.pipeline("R3").unwrap().status,
            PipelineStatus::AwaitingGate
        );
    }

    #[test]
    fn a_stop_ends_an_active_pipeline_and_leaves_an_ended_one() {
        let dir = TempDir::new("pipeline-stop");
        let runner = runner(&dir);
        insert(&runner, running("R1", std::process::id()));
        insert(&runner, gated("R2"));
        let mut done = gated("R3");
        done.status = PipelineStatus::Completed;
        insert(&runner, done);
        // Stopping a follow-up asked at the gate leaves the gate waiting.
        runner.stop_running_pipeline("R2");
        assert_eq!(
            runner.pipeline("R2").unwrap().status,
            PipelineStatus::AwaitingGate
        );
        for id in ["R1", "R2", "R3", "R9"] {
            runner.stop_pipeline(id);
        }
        let r1 = runner.pipeline("R1").unwrap();
        assert_eq!(r1.status, PipelineStatus::Stopped);
        assert_eq!(r1.stages[2].status, StageStatus::Failed);
        assert_eq!(r1.stages[2].error.as_deref(), Some("stopped by engineer"));
        let r2 = runner.pipeline("R2").unwrap();
        assert_eq!(r2.status, PipelineStatus::Stopped);
        assert_eq!(r2.stages[1].status, StageStatus::Completed);
        assert_eq!(
            runner.pipeline("R3").unwrap().status,
            PipelineStatus::Completed
        );
    }

    #[test]
    fn a_failed_start_fails_only_the_current_stage_run_it_names() {
        let dir = TempDir::new("pipeline-fail-run");
        let runner = runner(&dir);
        let mut pipeline = running("R1", std::process::id());
        pipeline.stages[2].run_id = Some("R3".to_owned());
        insert(&runner, pipeline);
        insert(&runner, gated("R2"));
        runner.fail_pipeline_run("R1", "R2", "old".to_owned());
        runner.fail_pipeline_run("R2", "R2-1", "at the gate".to_owned());
        runner.fail_pipeline_run("R9", "R3", "gone".to_owned());
        assert_eq!(
            runner.pipeline("R1").unwrap().status,
            PipelineStatus::Running
        );
        assert_eq!(
            runner.pipeline("R2").unwrap().status,
            PipelineStatus::AwaitingGate
        );
        runner.fail_pipeline_run("R1", "R3", "spawn failed".to_owned());
        let failed = runner.pipeline("R1").unwrap();
        assert_eq!(failed.status, PipelineStatus::Failed);
        assert_eq!(failed.stages[2].error.as_deref(), Some("spawn failed"));
    }

    #[test]
    fn stage_runs_lead_back_to_their_pipeline_its_thread_and_its_pull_request_text() {
        let dir = TempDir::new("pipeline-lookups");
        let runner = runner(&dir);
        let mut issue = gated("R1");
        issue.history_run_ids = vec!["R0".to_owned()];
        issue.plan = lane::parse_plan(&reply(PLAN)).ok();
        insert(&runner, issue);
        let mut pr = sample(
            "R7",
            WorkKind::PullRequest,
            PipelineStatus::Completed,
            &HARD[..1],
        );
        pr.created_at = 5;
        pr.title = " Review it ".to_owned();
        pr.stages[0].run_id = Some("R7".to_owned());
        insert(&runner, pr);

        let ids = runner.pipeline_run_ids();
        for id in ["R0", "R1", "R1-0", "R1-1", "R7"] {
            assert!(ids.contains(id), "{id}: {ids:?}");
        }
        assert_eq!(runner.thread_of_pipeline_run("R1-1").as_deref(), Some("R1"));
        assert_eq!(runner.thread_of_pipeline_run("R0").as_deref(), Some("R1"));
        assert_eq!(runner.thread_of_pipeline_run("R8"), None);
        // Another window's, started since this one read the file.
        write_file(&runner.repo.pipelines_file(), &[gated("R9")]);
        assert_eq!(runner.thread_of_pipeline_run("R9-1").as_deref(), Some("R9"));
        assert_eq!(runner.thread_of_pipeline_run("R8"), None);
        // And once that file changed again, the newer one is read, not the one cached.
        write_file(&runner.repo.pipelines_file(), &[gated("R10")]);
        assert_eq!(
            runner.thread_of_pipeline_run("R10-1").as_deref(),
            Some("R10")
        );
        assert_eq!(runner.thread_of_pipeline_run("R9-1"), None);
        assert_eq!(
            runner.pipeline_commit_label("R1-0").as_deref(),
            Some("Issue #7 — stage 0 (Split the slot lock)")
        );
        assert_eq!(
            runner.pipeline_commit_label("R7").as_deref(),
            Some("PR #7 — stage 0 (Review it)")
        );
        assert_eq!(runner.pipeline_commit_label("R0"), None);

        let (title, body) = runner.pipeline_pr_text("R1").unwrap();
        assert_eq!(title, "Split the slot lock (#7)");
        assert!(body.starts_with("Closes #7\n"), "{body}");
        assert!(body.contains("### Summary\nSplit it"), "{body}");
        assert_eq!(runner.pipeline_pr_text("R7"), None);
        assert_eq!(runner.pipeline_pr_text("R9"), None);

        let listed: Vec<String> = runner.pipelines().into_iter().map(|p| p.id).collect();
        assert_eq!(listed, ["R7", "R1"], "newest first");

        // A title of any length on one line, a summary of any length, within GitHub's limits.
        let mut long = sample("R11", WorkKind::Issue, PipelineStatus::Running, &[]);
        long.title = format!("Split\nthe {}", "lock ".repeat(40));
        long.plan = runner.pipeline("R1").unwrap().plan.map(|mut plan| {
            plan.summary = "x".repeat(super::super::pull::BODY_LENGTH);
            plan
        });
        insert(&runner, long);
        let (title, body) = runner.pipeline_pr_text("R11").unwrap();
        assert_eq!(
            title.chars().count(),
            super::super::pull::TITLE_LENGTH,
            "{title}"
        );
        assert!(
            title.starts_with("Split the lock") && title.ends_with("lo (#7)"),
            "{title}"
        );
        assert!(body.starts_with("Closes #7\n"), "{body}");
        assert!(body.ends_with("(The plan goes on; the rest is in Postil.)"));
        assert!(body.chars().count() < super::super::pull::BODY_LENGTH + 50);

        // A cut inside the summary's code block closes it, so the line below is not code.
        let mut fenced = sample("R14", WorkKind::Issue, PipelineStatus::Running, &[]);
        fenced.plan = runner.pipeline("R1").unwrap().plan.map(|mut plan| {
            plan.summary = format!("```\n{}", "x".repeat(super::super::pull::BODY_LENGTH));
            plan
        });
        insert(&runner, fenced);
        let (_, body) = runner.pipeline_pr_text("R14").unwrap();
        assert!(
            body.ends_with("x\n```\n\n(The plan goes on; the rest is in Postil.)"),
            "{}",
            &body[body.len() - 80..]
        );

        // A body exactly at the limit is kept whole: R12 and R13 differ only in their summary.
        let with_summary = |id: &str, summary: String| {
            let mut pipeline = sample(id, WorkKind::Issue, PipelineStatus::Running, &[]);
            pipeline.plan = runner.pipeline("R1").unwrap().plan.map(|mut plan| {
                plan.summary = summary;
                plan
            });
            insert(&runner, pipeline);
            runner.pipeline_pr_text(id).unwrap().1
        };
        let room = super::super::pull::BODY_LENGTH - with_summary("R12", String::new()).len();
        let full = with_summary("R13", "y".repeat(room));
        assert_eq!(full.chars().count(), super::super::pull::BODY_LENGTH);
        assert!(full.ends_with("y\n"), "kept whole");
    }

    #[test]
    fn a_review_naming_another_pr_s_or_an_unknown_pipeline_is_refused_before_gh() {
        let dir = TempDir::new("pipeline-submit");
        let runner = runner(&dir);
        insert(&runner, gated("R1"));
        insert(
            &runner,
            sample("R2", WorkKind::PullRequest, PipelineStatus::Completed, &[]),
        );
        let submit = |pipeline: Option<&str>, number: u64| {
            runner.submit_pr_review(&SubmitPrReviewRequest {
                pipeline: pipeline.map(str::to_owned),
                number,
                verdict: PrReviewVerdict::Comment,
                body: String::new(),
                comments: Vec::new(),
                last_submitted_at: None,
            })
        };
        for (pipeline, number) in [(Some("R1"), 7), (Some("R2"), 8)] {
            let error = submit(pipeline, number).unwrap_err();
            assert!(
                matches!(error, Error::BadRequest(_)),
                "{pipeline:?}: {error}"
            );
        }
        // One not kept (pruned once finished) is said to be gone, not another PR's.
        assert!(matches!(
            submit(Some("R9"), 7),
            Err(Error::NoSuchPipeline { id }) if id == "R9"
        ));
        // The right one, or none, goes on to `gh`, which this runner's search path lacks.
        assert!(matches!(submit(Some("R2"), 7), Err(Error::NoGh)));
        assert!(matches!(submit(None, 8), Err(Error::NoGh)));
        assert!(runner.pipeline("R2").unwrap().pr_review_submitted.is_none());
        assert!(matches!(submit(None, 0), Err(Error::BadRequest(_))));
        // A post of a review of PR #7 under way: a second one waits for it, of whatever
        // pipeline. The one that ended (above, with no `gh`) holds nothing.
        lock(&runner.submitting_reviews).insert(7);
        let error = submit(Some("R2"), 7).unwrap_err();
        assert!(
            matches!(&error, Error::PipelineConflict(m) if m.contains("being posted already")),
            "{error}"
        );
        assert!(matches!(submit(None, 8), Err(Error::NoGh)));
        assert_eq!(*lock(&runner.submitting_reviews), HashSet::from([7]));
    }

    #[test]
    fn every_stage_s_prompt_names_its_task() {
        let dir = TempDir::new("pipeline-prompts");
        let runner = runner(&dir);
        let kinds = [StageKind::Plan, StageKind::PlanJudge, StageKind::Implement]
            .into_iter()
            .chain([StageKind::ReviewPropose, StageKind::ReviewJudge]);
        let stages: Vec<StageKind> = kinds.collect();
        for (kind, writable) in [
            (WorkKind::Issue, false),
            (WorkKind::PullRequest, false),
            (WorkKind::PullRequest, true),
        ] {
            let mut pipeline = sample("R1", kind, PipelineStatus::Running, &stages);
            pipeline.writable_pr = writable;
            pipeline.pr_diff = Some(Arc::from("diff --git a/x b/x\n"));
            for index in 0..stages.len() {
                let prompt = runner.build_stage_prompt(&pipeline, index, Some("Smaller."));
                assert!(
                    prompt.contains("Split the slot lock"),
                    "{kind:?} {writable} {index}: {prompt}"
                );
            }
        }
    }

    #[test]
    fn a_retried_plan_stage_plans_again_with_the_gate_s_feedback() {
        let dir = TempDir::new("pipeline-retry-feedback");
        let runner = runner(&dir);
        let mut pipeline = sample(
            "R1",
            WorkKind::Issue,
            PipelineStatus::Running,
            &[StageKind::Plan],
        );
        let plain = runner.build_stage_prompt(&pipeline, 0, None);
        assert!(!plain.contains("Revision feedback"), "{plain}");
        pipeline.revision_feedback = Some("Smaller steps.".to_owned());
        // A retry passes no feedback of its own: the stored one is used.
        let retried = runner.build_stage_prompt(&pipeline, 0, None);
        assert!(retried.contains("Smaller steps."), "{retried}");
        // A new revise's feedback is the one sent.
        let revised = runner.build_stage_prompt(&pipeline, 0, Some("Fewer files."));
        assert!(revised.contains("Fewer files.") && !revised.contains("Smaller steps."));
        // Kept on disk with the pipeline, and left out of the file when there is none.
        let json = serde_json::to_value(&pipeline).unwrap();
        assert_eq!(json["revisionFeedback"], "Smaller steps.");
        pipeline.revision_feedback = None;
        let json = serde_json::to_value(&pipeline).unwrap();
        assert!(json.get("revisionFeedback").is_none(), "{json}");
    }

    #[test]
    fn an_issue_review_without_its_implementation_run_reviews_the_issue_text() {
        let dir = TempDir::new("pipeline-issue-work");
        let runner = runner(&dir);
        let mut pipeline = running("R1", std::process::id());
        pipeline.implement_run_id = Some("R3".to_owned());
        pipeline.memories = vec![HubMemoryHit {
            id: "mem_1".to_owned(),
            summary: "s".to_owned(),
            kind: None,
        }];
        let work = runner.work_for_issue_review(&pipeline, pipeline.memory_block());
        assert!(
            work.prompt
                .starts_with("GitHub Issue #7: Split the slot lock\n")
                && work.prompt.contains("Runs wait on each other."),
            "{}",
            work.prompt
        );
        for implementer_only in [
            "Implement the solution",
            "Recall team memory",
            crate::report::ASK,
        ] {
            assert!(!work.prompt.contains(implementer_only), "{}", work.prompt);
        }
        assert!(work.reply.is_empty() && work.diffs.is_empty() && work.report.is_none());
        assert!(work.memories.contains("mem_1"));
    }

    #[test]
    fn an_owner_is_alive_while_it_holds_its_lock_and_not_after() {
        let dir = TempDir::new("pipeline-owner");
        let file = dir.path().join("postil/pipelines.json");
        let other = std::process::id() + 1;
        assert!(!other_owner_alive(&file, other), "no lock file: gone");

        // Another process's lock, held: the pipeline is still running there.
        let path = owner_lock_file(&file, other);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let held = fs::File::create(&path).unwrap();
        held.try_lock().unwrap();
        assert!(other_owner_alive(&file, other));

        // Released (a crash releases it too): gone, and its file is cleaned up. A process
        // another test forks meanwhile holds a copy of the lock until it execs, a moment.
        drop(held);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while other_owner_alive(&file, other) {
            assert!(
                std::time::Instant::now() < deadline,
                "the lock was never let go"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!path.exists());

        // This process's own is never "another" owner, and dropping it removes its file.
        let mine = hold_owner_lock(&file).unwrap();
        let own_path = owner_lock_file(&file, std::process::id());
        assert!(own_path.exists());
        assert!(!other_owner_alive(&file, std::process::id()));
        drop(mine);
        assert!(!own_path.exists());
        assert!(!other_owner_alive(&file, 0));
    }

    #[test]
    fn a_save_moves_a_pr_diff_to_its_own_file_and_it_is_read_from_there() {
        let dir = TempDir::new("pipeline-diff");
        let file = dir.path().join("postil/pipelines.json");
        let json = serde_json::json!({
            "version": PIPELINES_VERSION,
            "pipelines": [],
        });
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, json.to_string()).unwrap();
        assert_eq!(load_pipelines(&file).len(), 0);

        let mut map = HashMap::new();
        let pipeline = PipelineRun {
            id: "P1".to_owned(),
            lane: Lane::Middle,
            kind: WorkKind::PullRequest,
            number: 4,
            title: "t".to_owned(),
            body: String::new(),
            url: String::new(),
            labels: Vec::new(),
            base_branch: None,
            head_branch: None,
            head_oid: None,
            pr_diff: Some(Arc::from("diff --git a/x b/x\n")),
            human_gate: false,
            use_memory: false,
            status: PipelineStatus::Completed,
            current_stage: 0,
            stages: Vec::new(),
            plan: None,
            plan_reply: None,
            plan_judge: None,
            accepted_proposals: Vec::new(),
            extra_instructions: None,
            ci_context: None,
            revision_feedback: None,
            findings: Vec::new(),
            memories: Vec::new(),
            implement_run_id: None,
            history_run_ids: Vec::new(),
            pr_review_submitted: None,
            writable_pr: false,
            owner_pid: None,
            created_at: 1,
            seen: None,
        };
        map.insert(pipeline.id.clone(), pipeline);
        save_pipelines(&file, &mut map);

        let written = fs::read_to_string(&file).unwrap();
        assert!(!written.contains("diff --git"), "{written}");
        assert_eq!(
            fs::read_to_string(pipeline_diff_file(&file, "P1")).unwrap(),
            "diff --git a/x b/x\n"
        );
        let loaded = load_pipelines(&file);
        assert_eq!(loaded["P1"].pr_diff, None, "read only when asked for");
        assert_eq!(
            pr_diff_of(&file, &loaded["P1"]).as_deref(),
            Some("diff --git a/x b/x\n")
        );
        assert!(read_pipelines_summary(&file)[0].pr_diff.is_none());
    }

    #[test]
    fn delete_work_item_removes_finished_pipeline_logs_diff_and_refuses_active() {
        let dir = TempDir::new("work-delete");
        let runner = runner(&dir);
        let file = runner.repo.pipelines_file();
        let runs_dir = runner.repo.runs_dir();
        fs::create_dir_all(&runs_dir).unwrap();

        let mut done_pipe = sample(
            "R1",
            WorkKind::PullRequest,
            PipelineStatus::Completed,
            &[StageKind::ReviewPropose],
        );
        done_pipe.stages[0].run_id = Some("R2".to_owned());
        done_pipe.pr_diff = Some(Arc::from("diff --git a/a b/a\n"));
        done_pipe.pr_review_submitted = Some(PrSubmitted {
            verdict: crate::github::PrReviewVerdict::Approve,
            comments_count: 0,
            submitted_at: 100,
        });

        let active_pipe = sample(
            "R3",
            WorkKind::Issue,
            PipelineStatus::AwaitingGate,
            &[StageKind::Plan, StageKind::Implement],
        );

        {
            let mut map = lock(&runner.pipelines);
            map.insert(done_pipe.id.clone(), done_pipe);
            map.insert(active_pipe.id.clone(), active_pipe);
            save_pipelines(&file, &mut map);
        }

        let header = |id: &str| {
            format!(
                "{{\"version\":10,\"id\":\"{id}\",\"agent\":\"Fake\",\"notes\":[],\"prompt\":\"work\",\"startedAt\":1}}\n"
            )
        };
        fs::write(runs_dir.join("R1.jsonl"), header("R1")).unwrap();
        fs::write(runs_dir.join("R2.jsonl"), header("R2")).unwrap();
        fs::write(runs_dir.join("R3.jsonl"), header("R3")).unwrap();
        assert!(pipeline_diff_file(&file, "R1").exists());

        // Active pipeline must be refused.
        assert!(matches!(
            runner.delete_work_item("R3"),
            Err(Error::PipelineConflict(_))
        ));
        assert!(runner.pipeline("R3").is_some());
        assert!(runs_dir.join("R3.jsonl").exists());

        // Finished pipeline deletes pipeline entry, stage logs, and diff file.
        let report = runner.delete_work_item("R1").unwrap();
        assert_eq!(report.removed_pipelines, 1);
        assert_eq!(report.removed_runs, 2);
        assert!(report.freed_bytes > 0);
        assert!(runner.pipeline("R1").is_none());
        assert!(!runs_dir.join("R1.jsonl").exists());
        assert!(!runs_dir.join("R2.jsonl").exists());
        assert!(!pipeline_diff_file(&file, "R1").exists());
        // Persisted pipelines.json dropped R1 permanently and kept R3.
        let reloaded = load_pipelines(&file);
        assert!(!reloaded.contains_key("R1"));
        assert!(reloaded.contains_key("R3"));
    }

    fn seed_test_thread(
        repo: &Repo,
        wt_base: &Path,
        id: &str,
        state: crate::thread::State,
        ahead: bool,
    ) {
        let fork = "1111111111111111111111111111111111111111";
        let tip = if ahead {
            "2222222222222222222222222222222222222222"
        } else {
            fork
        };
        crate::thread::add(
            repo,
            &crate::thread::Thread {
                id: id.to_owned(),
                path: wt_base.join(id),
                branch: format!("postil/{id}-test"),
                fork: fork.to_owned(),
                base: None,
                tip: tip.to_owned(),
                last_run: 1,
                state,
                skipped: Vec::new(),
                pull_request: None,
                mode: crate::thread::Mode::Work,
            },
        )
        .unwrap();
    }

    #[test]
    fn clear_done_work_sweeps_safe_done_items_and_orphans_while_preserving_active_and_unapplied() {
        let dir = TempDir::new("work-clear-done");
        let runner = runner(&dir);
        let file = runner.repo.pipelines_file();
        let runs_dir = runner.repo.runs_dir();
        fs::create_dir_all(&runs_dir).unwrap();

        // R1: unapplied Issue (keep), R2: stopped Issue (clear), R3: unsubmitted PR (keep),
        // R4: active gate (keep).
        let seeded = [
            sample(
                "R1",
                WorkKind::Issue,
                PipelineStatus::Completed,
                &[StageKind::Implement],
            ),
            sample(
                "R2",
                WorkKind::Issue,
                PipelineStatus::Stopped,
                &[StageKind::Implement],
            ),
            sample(
                "R3",
                WorkKind::PullRequest,
                PipelineStatus::Completed,
                &[StageKind::ReviewPropose],
            ),
            sample(
                "R4",
                WorkKind::Issue,
                PipelineStatus::AwaitingGate,
                &[StageKind::Plan, StageKind::Implement],
            ),
        ];
        {
            let mut map = lock(&runner.pipelines);
            for p in seeded {
                map.insert(p.id.clone(), p);
            }
            save_pipelines(&file, &mut map);
        }

        let wt = dir.path().join("wt");
        seed_test_thread(&runner.repo, &wt, "R1", crate::thread::State::Open, true);
        seed_test_thread(
            &runner.repo,
            &wt,
            "R2",
            crate::thread::State::Discarded,
            false,
        );
        seed_test_thread(
            &runner.repo,
            &wt,
            "R5",
            crate::thread::State::Applied,
            false,
        );

        for (id, extra) in [
            ("R1", ""),
            ("R2", ""),
            ("R3", ""),
            ("R4", ""),
            ("R5", ""),
            ("R6", ",\"readOnly\":true,\"plan\":\"P1\""),
        ] {
            let line = format!(
                "{{\"version\":10,\"id\":\"{id}\",\"agent\":\"Fake\",\"notes\":[],\"prompt\":\"work\",\"startedAt\":1{extra}}}\n"
            );
            fs::write(runs_dir.join(format!("{id}.jsonl")), line).unwrap();
        }
        // R7: Unreadable/corrupt log must be preserved by clear_done_work.
        fs::write(runs_dir.join("R7.jsonl"), "not-valid-json\n").unwrap();

        let report = runner.clear_done_work().unwrap();
        assert_eq!(report.removed_pipelines, 1, "only R2 pipeline cleared");
        assert_eq!(report.removed_threads, 2, "R2 and R5 threads cleared");
        assert_eq!(report.removed_runs, 3, "R2, R5, and orphaned R6 cleared");
        assert_eq!(report.kept_unapplied, 1, "R1 unapplied worktree kept");
        assert!(report.freed_bytes > 0);
        assert!(runs_dir.join("R7.jsonl").exists(), "unreadable R7 kept");

        for kept in ["R1", "R3", "R4"] {
            assert!(runner.pipeline(kept).is_some(), "{kept} pipeline kept");
            assert!(
                runs_dir.join(format!("{kept}.jsonl")).exists(),
                "{kept} log kept"
            );
        }
        assert!(crate::thread::find(&runner.repo, "R1").unwrap().is_some());
        for gone in ["R2", "R5", "R6"] {
            assert!(runner.pipeline(gone).is_none(), "{gone} pipeline gone");
            assert!(
                !runs_dir.join(format!("{gone}.jsonl")).exists(),
                "{gone} log gone"
            );
            assert!(crate::thread::find(&runner.repo, gone).unwrap().is_none());
        }
    }
}
