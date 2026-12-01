//! Multi-stage Lane Pipeline orchestration (`Easy`, `Middle`, `Hard`) for implementing GitHub
//! Issues and reviewing Pull Requests inside isolated Postil worktrees.
//!
//! Each pipeline belongs to one thread (keyed by its first run id, e.g., `R12`), persists its
//! state in `<git dir>/postil/pipelines.json` so Plan Gates and stage history survive restarts,
//! and executes every stage as a real Postil [`Run`] in the thread's worktree.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::agents::{self, AgentChoice};
use crate::error::{Error, Result, error_chain};
use crate::files::{
    self, Stored, is_newer_version, load_versioned, save_json_relaxed, write_atomically,
};
use crate::github::{self, PrReviewComment, PrReviewVerdict};
use crate::lane::{
    self, Lane, PlanDocument, PlanJudgeResult, PlanProposal, ResolvedStage, StageKind, TaskContext,
    WorkKind,
};
use crate::memory::{HubMemoryHit, HubRecallRequest};
use crate::notes::Prompt;
use crate::review::{self, Finding, MemoryBlock, MemoryNote, Work};
use crate::run::log::{Origin, Run};
use crate::run::{Content, Conversation, NewRun, Place, Runner, lock};
use crate::settings::{CapabilityTier, Settings, TeamMemory};
use crate::skills;
use crate::thread::Mode;

const PIPELINES_VERSION: u32 = 1;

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
    #[serde(default)]
    pub(crate) model: Option<String>,
    pub(crate) command: String,
    pub(crate) read_only: bool,
    #[serde(default)]
    pub(crate) diverse: bool,
    #[serde(default)]
    pub(crate) run_id: Option<String>,
    pub(crate) status: StageStatus,
    #[serde(default)]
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
    /// Resolved PR head commit OID (used to fork the review worktree and pin `commit_id` on
    /// GitHub review submission).
    #[serde(default)]
    pub(crate) head_oid: Option<String>,
    /// Cached PR diff for PR review pipelines. Stored externally in `pipelines/<id>.diff` on
    /// disk; kept in memory for prompt building and diff display.
    #[serde(default)]
    pub(crate) pr_diff: Option<String>,
    pub(crate) human_gate: bool,
    pub(crate) use_memory: bool,
    pub(crate) status: PipelineStatus,
    /// Index in `stages` currently running or waiting at the gate.
    pub(crate) current_stage: usize,
    pub(crate) stages: Vec<PipelineStageRecord>,
    #[serde(default)]
    pub(crate) plan: Option<PlanDocument>,
    #[serde(default)]
    pub(crate) plan_reply: Option<String>,
    #[serde(default)]
    pub(crate) plan_judge: Option<PlanJudgeResult>,
    #[serde(default)]
    pub(crate) accepted_proposals: Vec<String>,
    #[serde(default)]
    pub(crate) extra_instructions: Option<String>,
    #[serde(default)]
    pub(crate) findings: Vec<Finding>,
    #[serde(default)]
    pub(crate) memories: Vec<HubMemoryHit>,
    #[serde(default)]
    pub(crate) implement_run_id: Option<String>,
    /// Superseded run IDs (e.g. from prior Plan Gate revisions) kept so their logs aren't purged.
    #[serde(default)]
    pub(crate) history_run_ids: Vec<String>,
    #[serde(default)]
    pub(crate) pr_review_submitted: Option<PrSubmitted>,
    /// True when a `PullRequest` pipeline runs in writable "Fix & Ready" mode on the PR's head
    /// branch rather than read-only review mode.
    #[serde(default)]
    pub(crate) writable_pr: bool,
    /// PID of the Postil process that launched/owns this pipeline, used by `read_pipelines` to
    /// distinguish a pipeline still running in another window from one stranded by a crash.
    #[serde(default)]
    pub(crate) owner_pid: Option<u32>,
    #[serde(default)]
    pub(crate) created_at: u64,
}

impl PipelineRun {
    fn task_context(&self) -> TaskContext {
        TaskContext {
            kind: self.kind,
            number: self.number,
            title: self.title.clone(),
            body: self.body.clone(),
            url: self.url.clone(),
            labels: self.labels.clone(),
            base_branch: self.base_branch.clone(),
            head_branch: self.head_branch.clone(),
            diff: self.pr_diff.clone(),
        }
    }

    fn memory_block(&self) -> MemoryBlock {
        let notes: Vec<MemoryNote> = self
            .memories
            .iter()
            .map(|hit| MemoryNote {
                id: hit.id.clone(),
                kind: hit.kind.clone().unwrap_or_else(|| "context".to_owned()),
                author: "team".to_owned(),
                summary: hit.summary.clone(),
                body: hit.summary.clone(),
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
    /// Optional focus instructions (e.g. failing CI summary or review goals) for writable PR runs.
    #[serde(default)]
    pub(crate) extra_instructions: Option<String>,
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
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PipelinesFile {
    version: u32,
    pipelines: Vec<PipelineRun>,
}

/// Returns true when `pid` belongs to another live process on this machine.
fn other_process_alive(pid: u32) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    #[cfg(unix)]
    {
        std::process::Command::new("/bin/kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(unix))]
    {
        false
    }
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

/// Reads persisted pipelines from `<git dir>/postil/pipelines.json` without mutating the file.
/// Used by the Hub to display pipeline status for monitored repos that are not currently open.
/// Any persisted `Running` entry whose owning Postil process is no longer alive is normalized to
/// `Stopped` in memory so a crashed session never locks the Hub, while a pipeline actively running
/// in another Postil window stays `Running`.
pub(crate) fn read_pipelines(file: &Path) -> Vec<PipelineRun> {
    match load_versioned::<PipelinesFile>(file, PIPELINES_VERSION) {
        Stored::Current(stored) => stored
            .pipelines
            .into_iter()
            .map(|mut p| {
                if p.status == PipelineStatus::Running
                    && !p.owner_pid.is_some_and(other_process_alive)
                {
                    p.status = PipelineStatus::Stopped;
                    for stage in &mut p.stages {
                        if stage.status == StageStatus::Running {
                            stage.status = StageStatus::Failed;
                            stage.error = Some("interrupted when Postil closed".to_owned());
                        }
                    }
                }
                if p.pr_diff.is_none() && p.kind == WorkKind::PullRequest {
                    p.pr_diff = fs::read_to_string(pipeline_diff_file(file, &p.id)).ok();
                }
                p
            })
            .collect(),
        Stored::Newer | Stored::Nothing => Vec::new(),
    }
}

/// Marks a persisted `AwaitingGate` pipeline as `Stopped` on disk for a non-open monitored repo.
pub(crate) fn discard_persisted_gate(file: &Path, pipeline_id: &str) -> Result<()> {
    let _guard = files::lock(&pipelines_lock_file(file)).ok();
    let mut map = match load_versioned::<PipelinesFile>(file, PIPELINES_VERSION) {
        Stored::Current(stored) => stored
            .pipelines
            .into_iter()
            .map(|p| (p.id.clone(), p))
            .collect::<HashMap<_, _>>(),
        Stored::Newer | Stored::Nothing => HashMap::new(),
    };
    let Some(pipeline) = map.get_mut(pipeline_id) else {
        return Err(Error::BadRequest(format!(
            "pipeline {pipeline_id} not found"
        )));
    };
    if pipeline.status != PipelineStatus::AwaitingGate {
        return Err(Error::BadRequest(format!(
            "pipeline {pipeline_id} is not awaiting plan approval"
        )));
    }
    pipeline.status = PipelineStatus::Stopped;
    save_pipelines_unlocked(file, &map);
    Ok(())
}

/// Reads persisted pipelines without loading externalized `.diff` files (used by `/api/inbox`).
pub(crate) fn read_pipelines_summary(file: &Path) -> Vec<PipelineRun> {
    if !file.exists() {
        return Vec::new();
    }
    match load_versioned::<PipelinesFile>(file, PIPELINES_VERSION) {
        Stored::Current(stored) => stored
            .pipelines
            .into_iter()
            .map(|mut p| {
                if p.status == PipelineStatus::Running
                    && !p.owner_pid.is_some_and(other_process_alive)
                {
                    p.status = PipelineStatus::Stopped;
                    for stage in &mut p.stages {
                        if stage.status == StageStatus::Running {
                            stage.status = StageStatus::Failed;
                            stage.error = Some("interrupted when Postil closed".to_owned());
                        }
                    }
                }
                p
            })
            .collect(),
        Stored::Newer | Stored::Nothing => Vec::new(),
    }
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
                if p.status == PipelineStatus::Running
                    && !p.owner_pid.is_some_and(other_process_alive)
                {
                    p.status = PipelineStatus::Stopped;
                    for stage in &mut p.stages {
                        if stage.status == StageStatus::Running {
                            stage.status = StageStatus::Failed;
                            stage.error = Some("interrupted when Postil closed".to_owned());
                        }
                    }
                    changed = true;
                }
                if p.pr_diff.is_none() && p.kind == WorkKind::PullRequest {
                    p.pr_diff = fs::read_to_string(pipeline_diff_file(file, &p.id)).ok();
                }
                map.insert(p.id.clone(), p);
            }
            if changed {
                save_pipelines_unlocked(file, &map);
            }
            map
        }
        Stored::Newer | Stored::Nothing => HashMap::new(),
    }
}

fn save_pipelines(file: &Path, map: &HashMap<String, PipelineRun>) {
    let _guard = files::lock(&pipelines_lock_file(file)).ok();
    save_pipelines_unlocked(file, map);
}

fn save_pipelines_unlocked(file: &Path, map: &HashMap<String, PipelineRun>) {
    if is_newer_version(file, PIPELINES_VERSION) {
        return;
    }
    let mut list: Vec<PipelineRun> = map
        .values()
        .cloned()
        .map(|mut p| {
            if let Some(diff) = p.pr_diff.take() {
                let diff_path = pipeline_diff_file(file, &p.id);
                if !diff_path.exists() {
                    drop(write_atomically(&diff_path, diff.as_bytes()));
                }
            }
            p
        })
        .collect();
    list.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    let stored = PipelinesFile {
        version: PIPELINES_VERSION,
        pipelines: list,
    };
    drop(save_json_relaxed(file, &stored));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StageOutcome {
    Continue,
    PauseAtGate,
    Failed,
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

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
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

impl Runner {
    /// Lists every pipeline for this repository, newest first.
    pub(crate) fn pipelines(&self) -> Vec<PipelineRun> {
        let mut list: Vec<PipelineRun> = lock(&self.pipelines).values().cloned().collect();
        list.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| b.id.cmp(&a.id))
        });
        list
    }

    /// Returns one pipeline by its root thread id.
    pub(crate) fn pipeline(&self, id: &str) -> Option<PipelineRun> {
        lock(&self.pipelines).get(id).cloned()
    }

    /// Run ids owned by any pipeline (so `delete_runs_without_notes` keeps their logs).
    pub(super) fn pipeline_run_ids(&self) -> HashSet<String> {
        let guard = lock(&self.pipelines);
        let mut ids = HashSet::new();
        for p in guard.values() {
            ids.insert(p.id.clone());
            for run_id in &p.history_run_ids {
                ids.insert(run_id.clone());
            }
            for stage in &p.stages {
                if let Some(run_id) = &stage.run_id {
                    ids.insert(run_id.clone());
                }
            }
        }
        ids
    }

    /// Returns the root thread id if `run_id` is any stage of a pipeline (so `thread_of`
    /// resolves stage runs `R2..Rn` back to the pipeline's root worktree thread `R1`).
    pub(super) fn thread_of_pipeline_run(&self, run_id: &str) -> Option<String> {
        let guard = lock(&self.pipelines);
        for p in guard.values() {
            if p.id == run_id
                || p.history_run_ids.iter().any(|id| id == run_id)
                || p.stages
                    .iter()
                    .any(|st| st.run_id.as_deref() == Some(run_id))
            {
                return Some(p.id.clone());
            }
        }
        None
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

    /// Whether any pipeline is currently running (including inter-stage transitions).
    pub(super) fn has_running_pipeline(&self) -> bool {
        lock(&self.pipelines)
            .values()
            .any(|p| p.status == PipelineStatus::Running)
    }

    /// Marks every `Running` pipeline as `Stopped` when the project or app closes.
    pub(super) fn stop_all_pipelines(&self) {
        let mut map = lock(&self.pipelines);
        let mut changed = false;
        for pipeline in map.values_mut() {
            if pipeline.status == PipelineStatus::Running {
                pipeline.status = PipelineStatus::Stopped;
                if let Some(stage) = pipeline.stages.get_mut(pipeline.current_stage)
                    && stage.status == StageStatus::Running
                {
                    stage.status = StageStatus::Failed;
                    stage.error = Some("stopped: Postil closed the project".to_owned());
                }
                changed = true;
            }
        }
        if changed {
            save_pipelines(&self.repo.pipelines_file(), &map);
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
        save_pipelines(&self.repo.pipelines_file(), &map);
    }

    /// Starts a new Lane pipeline (`Easy`, `Middle`, or `Hard`) for a GitHub Issue or PR.
    ///
    /// # Errors
    ///
    /// Returns errors from stage resolution, git `HEAD` lookup, or launching the first stage.
    #[expect(
        clippy::too_many_lines,
        reason = "coordinates stage resolution, PR diff fetch, memory recall, launch, and persistence in one flow"
    )]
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
        {
            let mut starting = lock(&self.starting_pipelines);
            if starting.contains(&key) {
                return Err(Error::BadRequest(format!(
                    "A pipeline is already starting for #{}",
                    request.number,
                )));
            }
            if let Some(existing) = lock(&self.pipelines).values().find(|p| {
                p.kind == request.kind && p.number == request.number && p.status.is_active()
            }) {
                return Err(Error::BadRequest(format!(
                    "Pipeline {} is already {} for #{}",
                    existing.id,
                    existing.status.label(),
                    request.number,
                )));
            }
            starting.insert(key);
        }
        let _reservation = StartReservation { runner: self, key };
        let template_lane = match request.lane {
            Lane::Custom => match request.base_lane {
                Some(Lane::Custom) | None => Lane::Middle,
                Some(other) => other,
            },
            other => other,
        };
        let stage_kind = if request.kind == WorkKind::PullRequest && request.writable_pr {
            WorkKind::Issue
        } else {
            request.kind
        };
        let mut resolved: Vec<ResolvedStage> =
            lane::resolve_stages(settings, template_lane, stage_kind)?;
        if !request.stage_overrides.is_empty() {
            if request.stage_overrides.len() != resolved.len() {
                return Err(Error::BadRequest(format!(
                    "stageOverrides length {} does not match {} stage(s) for {} lane",
                    request.stage_overrides.len(),
                    resolved.len(),
                    template_lane.label(),
                )));
            }
            for (stage, ov) in resolved.iter_mut().zip(request.stage_overrides.iter()) {
                let model = ov
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .map(ToOwned::to_owned);
                let choice = settings.choice(&ov.agent, model)?;
                stage.agent.clone_from(&choice.name);
                stage.model.clone_from(&choice.model);
                stage.choice = choice;
            }
            for idx in 1..resolved.len() {
                let prev = &resolved[idx - 1];
                let curr_diverse =
                    resolved[idx].agent != prev.agent || resolved[idx].model != prev.model;
                resolved[idx].diverse = curr_diverse;
            }
        }
        let team_memory = settings.team_memory();
        let human_gate = request
            .human_gate
            .unwrap_or(settings.lanes().hard_human_gate);

        // Fetch PR diff and resolve the PR's head commit when reviewing a PR so the read-only
        // worktree checks out the PR's actual code rather than the engineer's local HEAD.
        let (pr_diff, head_oid, fork) = if request.kind == WorkKind::PullRequest {
            let search_path = self.agents.wait();
            let gh = agents::find_program("gh", &search_path).ok_or(Error::NoGh)?;
            let diff = github::pr_diff(&gh, self.repo.root(), &search_path, request.number)?;
            let resolved_pr_head = request
                .head_oid
                .as_deref()
                .and_then(|oid| self.repo.resolve_commit(oid).ok().flatten())
                .or_else(|| {
                    let remote = self.repo.default_remote().ok().flatten()?;
                    self.repo
                        .fetch_pr_head(&remote, request.number, &search_path)
                        .ok()
                });
            let fork = resolved_pr_head.clone().ok_or_else(|| {
                Error::BadRequest(format!(
                    "could not resolve or fetch PR #{} head commit from the git remote",
                    request.number
                ))
            })?;
            let recorded_oid = resolved_pr_head.or(request.head_oid);
            (Some(diff), recorded_oid, fork)
        } else {
            let fork = self.repo.head()?.ok_or(Error::NoCommit)?;
            (None, request.head_oid, fork)
        };

        // Enrich with hippius-mem recalls only when team memory is explicitly enabled.
        let memories = if team_memory == TeamMemory::On {
            if !request.memories.is_empty() {
                request.memories
            } else if self.memory.is_ready() {
                let repo_name = self.repo.memory_name();
                let query = format!("{} {}", request.title, request.labels.join(" "));
                self.memory.recall_for_hub_repo(&HubRecallRequest {
                    repo_dir: self.repo.root(),
                    repo_name: repo_name.as_deref(),
                    query: &query,
                    limit: 6,
                    wait_for_check: false,
                })
            } else {
                Vec::new()
            }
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

        let writable_pr = request.kind == WorkKind::PullRequest && request.writable_pr;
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
        let pr_url_for_thread = request.url.clone();
        let pr_head_branch_for_thread = request.head_branch.clone();
        let pr_is_draft_for_thread = request.is_draft;
        let pr_head_oid_for_thread = head_oid.clone();
        let mut draft = PipelineRun {
            id: String::new(),
            lane: request.lane,
            kind: request.kind,
            number: request.number,
            title: request.title.clone(),
            body: request.body,
            url: request.url,
            labels: request.labels,
            base_branch: request.base_branch,
            head_branch: request.head_branch,
            head_oid,
            pr_diff,
            human_gate,
            use_memory: team_memory == TeamMemory::On,
            status: PipelineStatus::Running,
            current_stage: 0,
            stages,
            plan: None,
            plan_reply: None,
            plan_judge: None,
            accepted_proposals: Vec::new(),
            extra_instructions: request.extra_instructions,
            findings: Vec::new(),
            memories,
            implement_run_id: None,
            history_run_ids: Vec::new(),
            pr_review_submitted: None,
            writable_pr,
            owner_pid: Some(std::process::id()),
            created_at: now_secs(),
        };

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
        let skill_kind = if draft.writable_pr {
            WorkKind::Issue
        } else {
            draft.kind
        };
        let skill_task = Some(skills::for_pipeline_stage(
            skill_kind,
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
        // agent cannot race ahead of `self.pipelines` registration in `advance_pipeline`.
        let mut registered_id: Option<String> = None;
        let launch_result = self.launch(self.slots(), new, |run_id| {
            let root_id = run_id.to_owned();
            draft.id.clone_from(&root_id);
            draft.stages[0].run_id = Some(root_id.clone());
            if draft.stages[0].kind == StageKind::Implement {
                draft.implement_run_id = Some(root_id.clone());
            }
            {
                let mut map = lock(&self.pipelines);
                map.insert(root_id.clone(), draft.clone());
                save_pipelines(&self.repo.pipelines_file(), &map);
            }
            registered_id = Some(root_id);
            Ok(Content {
                notes: Vec::new(),
                prompt: Prompt {
                    text: first_prompt,
                    files: Vec::new(),
                },
            })
        });
        if let Err(error) = launch_result {
            if let Some(root_id) = registered_id {
                let mut map = lock(&self.pipelines);
                map.remove(&root_id);
                save_pipelines(&self.repo.pipelines_file(), &map);
            }
            return Err(error);
        }

        if writable_pr
            && let Some(root_id) = &registered_id
            && !pr_url_for_thread.is_empty()
        {
            drop(crate::thread::update(&self.repo, root_id, |stored| {
                stored.pull_request = Some(crate::thread::PullRequest {
                    url: pr_url_for_thread.clone(),
                    state: crate::thread::PullState::Open,
                    is_draft: pr_is_draft_for_thread,
                    last_pushed: pr_head_oid_for_thread.clone(),
                    target_ref: pr_head_branch_for_thread.clone(),
                });
            }));
        }

        (self.notify)();
        Ok(draft)
    }

    /// Approves a paused Hard Lane Plan Gate and launches Stage 3 (`Implement`).
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] if the pipeline does not exist or is not waiting at the gate.
    pub(crate) fn approve_pipeline_gate(
        self: &Arc<Self>,
        request: ApproveGateRequest,
    ) -> Result<PipelineRun> {
        let (prior, next_index) = {
            let mut map = lock(&self.pipelines);
            let pipeline = map.get_mut(&request.pipeline).ok_or_else(|| {
                Error::BadRequest(format!("no pipeline with id {:?}", request.pipeline))
            })?;
            if pipeline.status != PipelineStatus::AwaitingGate {
                return Err(Error::BadRequest(format!(
                    "pipeline {} is not waiting at the Plan Gate",
                    request.pipeline
                )));
            }
            if pipeline.stages.is_empty() {
                return Err(Error::BadRequest(format!(
                    "pipeline {} has no stages",
                    pipeline.id
                )));
            }
            let prior = pipeline.clone();
            pipeline.accepted_proposals = request.accepted_proposals;
            pipeline.extra_instructions = request.extra_instructions;
            pipeline.status = PipelineStatus::Running;
            let next = pipeline.current_stage + 1;
            if next >= pipeline.stages.len() {
                pipeline.status = PipelineStatus::Completed;
                let snapshot = pipeline.clone();
                save_pipelines(&self.repo.pipelines_file(), &map);
                return Ok(snapshot);
            }
            pipeline.current_stage = next;
            pipeline.stages[next].status = StageStatus::Running;
            save_pipelines(&self.repo.pipelines_file(), &map);
            (prior, next)
        };
        if let Err(error) = self.launch_next_pipeline_stage(&request.pipeline, next_index, None) {
            let mut map = lock(&self.pipelines);
            map.insert(request.pipeline, prior);
            save_pipelines(&self.repo.pipelines_file(), &map);
            return Err(error);
        }
        Ok(self
            .pipeline(&request.pipeline)
            .expect("pipeline exists after launch"))
    }

    /// Sends feedback back to Stage 1 (`Plan`) from a paused Hard Lane Plan Gate.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] if the pipeline is not waiting at the gate or feedback is blank.
    pub(crate) fn revise_pipeline_gate(
        self: &Arc<Self>,
        request: &ReviseGateRequest,
    ) -> Result<PipelineRun> {
        if request.feedback.trim().is_empty() {
            return Err(Error::BadRequest(
                "provide revision feedback for the planner".to_owned(),
            ));
        }
        let prior = {
            let mut map = lock(&self.pipelines);
            let pipeline = map.get_mut(&request.pipeline).ok_or_else(|| {
                Error::BadRequest(format!("no pipeline with id {:?}", request.pipeline))
            })?;
            if pipeline.status != PipelineStatus::AwaitingGate {
                return Err(Error::BadRequest(format!(
                    "pipeline {} is not waiting at the Plan Gate",
                    request.pipeline
                )));
            }
            if pipeline.stages.is_empty() {
                return Err(Error::BadRequest(format!(
                    "pipeline {} has no stages",
                    pipeline.id
                )));
            }
            let prior = pipeline.clone();
            pipeline.status = PipelineStatus::Running;
            pipeline.current_stage = 0;
            pipeline.plan = None;
            pipeline.plan_reply = None;
            pipeline.plan_judge = None;
            pipeline.accepted_proposals.clear();
            pipeline.extra_instructions = None;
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
            save_pipelines(&self.repo.pipelines_file(), &map);
            prior
        };
        if let Err(error) =
            self.launch_next_pipeline_stage(&request.pipeline, 0, Some(&request.feedback))
        {
            let mut map = lock(&self.pipelines);
            map.insert(request.pipeline.clone(), prior);
            save_pipelines(&self.repo.pipelines_file(), &map);
            return Err(error);
        }
        Ok(self
            .pipeline(&request.pipeline)
            .expect("pipeline exists after revise"))
    }

    /// Retries a `Failed` or `Stopped` pipeline from its failed/current stage without losing
    /// prior completed stages or the thread's worktree.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when the pipeline does not exist or is not failed/stopped.
    pub(crate) fn retry_pipeline(self: &Arc<Self>, pipeline_id: &str) -> Result<PipelineRun> {
        let (prior, retry_index) = {
            let mut map = lock(&self.pipelines);
            let pipeline = map
                .get_mut(pipeline_id)
                .ok_or_else(|| Error::BadRequest(format!("no pipeline with id {pipeline_id:?}")))?;
            if !matches!(
                pipeline.status,
                PipelineStatus::Failed | PipelineStatus::Stopped
            ) {
                return Err(Error::BadRequest(format!(
                    "pipeline {pipeline_id} is {:?}, not failed or stopped",
                    pipeline.status
                )));
            }
            if pipeline.stages.is_empty() {
                return Err(Error::BadRequest(format!(
                    "pipeline {} has no stages",
                    pipeline.id
                )));
            }
            let prior = pipeline.clone();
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
            pipeline.status = PipelineStatus::Running;
            pipeline.owner_pid = Some(std::process::id());
            save_pipelines(&self.repo.pipelines_file(), &map);
            (prior, stage_idx)
        };
        if let Err(error) = self.launch_next_pipeline_stage(pipeline_id, retry_index, None) {
            let mut map = lock(&self.pipelines);
            map.insert(pipeline_id.to_owned(), prior);
            save_pipelines(&self.repo.pipelines_file(), &map);
            return Err(error);
        }
        (self.notify)();
        Ok(self
            .pipeline(pipeline_id)
            .expect("pipeline exists after retry"))
    }

    /// Submits a PR review (selected findings + engineer notes) to GitHub via `gh`.
    ///
    /// # Errors
    ///
    /// [`Error::NoGh`] or [`Error::GitHub`] when `gh` is missing or fails.
    pub(crate) fn submit_pr_review(
        &self,
        request: &SubmitPrReviewRequest,
    ) -> Result<github::PrReviewOutcome> {
        let search_path = self.agents.wait();
        let gh = agents::find_program("gh", &search_path).ok_or(Error::NoGh)?;
        let (commit_id, pr_diff) = request
            .pipeline
            .as_deref()
            .and_then(|pid| {
                let map = lock(&self.pipelines);
                map.get(pid)
                    .map(|p| (p.head_oid.clone(), p.pr_diff.clone()))
            })
            .unwrap_or((None, None));
        let outcome = github::submit_pr_review(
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
                save_pipelines(&self.repo.pipelines_file(), &map);
            }
        }
        (self.notify)();
        Ok(outcome)
    }

    /// Marks any active (`Running` or `AwaitingGate`) pipeline in thread `thread_id` as Stopped.
    pub(crate) fn stop_pipeline(&self, thread_id: &str) {
        let mut map = lock(&self.pipelines);
        if let Some(pipeline) = map.get_mut(thread_id)
            && pipeline.status.is_active()
        {
            pipeline.status = PipelineStatus::Stopped;
            if let Some(stage) = pipeline.stages.get_mut(pipeline.current_stage)
                && stage.status == StageStatus::Running
            {
                stage.status = StageStatus::Failed;
                stage.error = Some("stopped by engineer".to_owned());
            }
            save_pipelines(&self.repo.pipelines_file(), &map);
            drop(map);
            (self.notify)();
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
        let (ended_id, reply_text) = {
            let state = ended.state();
            (state.header.id.clone(), state.reply())
        };

        let (next_step, cleanup_read_only): (Option<usize>, bool) = {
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
                != Some(ended_id.as_str())
            {
                return;
            }
            if !ended_well {
                pipeline.status = PipelineStatus::Failed;
                pipeline.stages[current].status = StageStatus::Failed;
                pipeline.stages[current].error = Some("stage did not complete cleanly".to_owned());
                save_pipelines(&self.repo.pipelines_file(), &map);
                (self.notify)();
                return;
            }

            match apply_stage_output(pipeline, current, &ended_id, &reply_text) {
                StageOutcome::Failed => {
                    pipeline.stages[current].status = StageStatus::Failed;
                    pipeline.status = PipelineStatus::Failed;
                    save_pipelines(&self.repo.pipelines_file(), &map);
                    (self.notify)();
                    return;
                }
                StageOutcome::PauseAtGate => {
                    pipeline.stages[current].status = StageStatus::Completed;
                    pipeline.status = PipelineStatus::AwaitingGate;
                    save_pipelines(&self.repo.pipelines_file(), &map);
                    (self.notify)();
                    return;
                }
                StageOutcome::Continue => {
                    pipeline.stages[current].status = StageStatus::Completed;
                }
            }

            let mut next = current + 1;
            // Skip write-capable Final Judge & Fixer when reviewers found zero issues.
            if next < pipeline.stages.len()
                && (pipeline.kind == WorkKind::Issue || pipeline.writable_pr)
                && pipeline.stages[next].kind == StageKind::ReviewJudge
                && pipeline.findings.is_empty()
            {
                pipeline.stages[next].status = StageStatus::Skipped;
                next += 1;
            }
            if next >= pipeline.stages.len() {
                pipeline.status = PipelineStatus::Completed;
                let all_read_only = pipeline.stages.iter().all(|s| s.read_only);
                save_pipelines(&self.repo.pipelines_file(), &map);
                (None, all_read_only)
            } else {
                pipeline.current_stage = next;
                pipeline.stages[next].status = StageStatus::Running;
                save_pipelines(&self.repo.pipelines_file(), &map);
                (Some(next), false)
            }
        };

        if cleanup_read_only {
            drop(self.end_thread(thread_id, crate::run::Ending::Discard));
            (self.notify)();
            return;
        }
        if next_step.is_none() {
            (self.notify)();
            return;
        }

        if let Some(next_index) = next_step
            && let Err(error) = self.launch_next_pipeline_stage(thread_id, next_index, None)
        {
            let mut map = lock(&self.pipelines);
            if let Some(pipeline) = map.get_mut(thread_id) {
                pipeline.status = PipelineStatus::Failed;
                if let Some(stage) = pipeline.stages.get_mut(next_index) {
                    stage.status = StageStatus::Failed;
                    stage.error = Some(error_chain(&error));
                }
                save_pipelines(&self.repo.pipelines_file(), &map);
            }
            (self.notify)();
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
            .ok_or_else(|| Error::BadRequest(format!("pipeline {thread_id} no longer exists")))?;
        let stage = pipeline
            .stages
            .get(stage_index)
            .ok_or_else(|| Error::BadRequest(format!("stage {stage_index} out of range")))?;
        let choice = pipeline
            .stage_choice(stage_index)
            .expect("stage_index validated above");
        let prompt_text = self.build_stage_prompt(&pipeline, stage_index, revision_feedback);
        let record = self.open_thread(thread_id)?;
        let team_memory = if pipeline.use_memory {
            TeamMemory::On
        } else {
            TeamMemory::Off
        };
        let stage_read_only = stage.read_only;
        let skill_kind = if pipeline.writable_pr {
            WorkKind::Issue
        } else {
            pipeline.kind
        };
        let skill_task = Some(skills::for_pipeline_stage(
            skill_kind,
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
        let mut recorded_run_id: Option<String> = None;
        let launch_result = self.launch(self.slots(), new, |run_id| {
            let owned = run_id.to_owned();
            {
                let mut map = lock(&self.pipelines);
                if let Some(stored) = map.get_mut(thread_id)
                    && let Some(st) = stored.stages.get_mut(stage_index)
                {
                    st.run_id = Some(owned.clone());
                    if st.kind == StageKind::Implement {
                        stored.implement_run_id = Some(owned.clone());
                    }
                    save_pipelines(&self.repo.pipelines_file(), &map);
                }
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
                    save_pipelines(&self.repo.pipelines_file(), &map);
                }
            }
            return Err(error);
        }
        (self.notify)();
        Ok(())
    }

    fn build_stage_prompt(
        &self,
        pipeline: &PipelineRun,
        stage_index: usize,
        revision_feedback: Option<&str>,
    ) -> String {
        let task = pipeline.task_context();
        let mem_block = pipeline.memory_block();
        let stage = &pipeline.stages[stage_index];
        let effective_kind = if pipeline.writable_pr {
            WorkKind::Issue
        } else {
            pipeline.kind
        };
        let base = match (effective_kind, stage.kind) {
            (WorkKind::Issue, StageKind::Plan) => {
                lane::plan_prompt(&task, &mem_block, revision_feedback)
            }
            (WorkKind::Issue, StageKind::PlanJudge) => lane::plan_judge_prompt(
                &task,
                pipeline.plan_reply.as_deref().unwrap_or(""),
                pipeline.plan.as_ref(),
                &mem_block,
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
        let (skill_task, access) =
            skills::for_pipeline_stage(effective_kind, stage.kind, stage.read_only);
        skills::apply_to_prompt(&base, &stage.agent, skill_task, access, None)
    }

    fn work_for_issue_review(&self, pipeline: &PipelineRun, memories: MemoryBlock) -> Work {
        let impl_id = pipeline.implement_run_id.as_deref().unwrap_or(&pipeline.id);
        if let Ok(run) = self.run_by_id(impl_id) {
            let mut work = run.state().work();
            if work.memories.is_empty() && !memories.is_empty() {
                work.memories = memories;
            }
            return work;
        }
        Work {
            prompt: format!(
                "Issue #{}: {}\n\n{}",
                pipeline.number, pipeline.title, pipeline.body
            ),
            reply: String::new(),
            diffs: Vec::new(),
            report: None,
            memories,
        }
    }

    /// Prefilled PR title and body when opening a draft PR from an Issue pipeline thread.
    pub(super) fn pipeline_pr_text(&self, thread_id: &str) -> Option<(String, String)> {
        let pipeline = self.pipeline(thread_id)?;
        if pipeline.kind != WorkKind::Issue {
            return None;
        }
        let title = format!("{} (#{})", pipeline.title, pipeline.number);
        let mut body = format!(
            "Closes #{}\n\nImplemented in Postil ({} Lane, thread {}).\n",
            pipeline.number,
            pipeline.lane.label(),
            pipeline.id
        );
        if let Some(plan) = &pipeline.plan {
            body.push_str(&format!("\n### Summary\n{}\n", plan.summary));
        }
        Some((title, body))
    }
}
