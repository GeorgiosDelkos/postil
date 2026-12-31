//! Multi-stage Lane Pipeline orchestration (`Easy`, `Middle`, `Hard`) for implementing GitHub
//! Issues and reviewing Pull Requests inside isolated Postil worktrees.
//!
//! Each pipeline belongs to one thread (keyed by its first run id, e.g., `R12`), persists its
//! state in `<git dir>/postil/pipelines.json` so Plan Gates and stage history survive restarts,
//! and executes every stage as a real Postil [`Run`] in the thread's worktree.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::agents::{self, AgentChoice};
use crate::autopilot::AutopilotRule;
use crate::effort::{EffortChoice, EffortRan};
use crate::error::{Error, Result, error_chain};
use crate::files::{self, Stored};
use crate::github::closing::{Markup, defuse};
use crate::github::issue_talk::{AskedIssue, IssueTalk, POSTED_PLAN};
use crate::github::{self, PrReviewComment, PrReviewVerdict};
use crate::hub::brief::sensitive_kind;
use crate::lane::{
    self, DecisionRequest, EvaluationNote, Lane, PlanDocument, PlanJudgeResult, PlanProposal,
    PlanStanding, ResolvedStage, RevisedPlan, StageKind, TaskContext, WorkKind,
};
use crate::memory::{HubMemoryHit, HubRecallRequest};
use crate::panics;
use crate::profile::PromptProfile;
use crate::review::{self, Finding, MemoryBlock, MemoryNote, Ruling, Work};
use crate::run::check::{CheckState, Checked, OwnCheck};
use crate::run::events::checked_run_number;
use crate::run::evidence;
use crate::run::log::{
    DeniedPermission, Origin, Run, log_file, read_header, run_number, run_numbers,
};
use crate::run::stage_limits::{force_stop, is_news};
use crate::run::{
    Content, NewRun, OpenRequest, Place, RequestKind, RequestState, RunRequest, Runner,
};
use crate::settings::{CapabilityTier, Settings, TeamMemory};
use crate::skills;
use crate::standards;
use crate::sync::lock;
use crate::thread::{self, Mode, PullState, State, Thread};
use crate::usage::now_secs;

/// The version of `pipelines.json` this build writes. 2 saves each option of a decision as an
/// object, `{option, tradeoffs}` ([`lane::DecisionOption`]), where 1 saved a string, which an
/// older Postil cannot read: it then refuses the file as a newer Postil's, rather than reading
/// it as broken and saving over it.
const PIPELINES_VERSION: u32 = 2;

/// Older versions of `pipelines.json` this build reads as they are
/// ([`store::load_pipelines_file`]).
const PIPELINES_VERSIONS_READ: [u32; 1] = [1];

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
    /// An agent stopped without guessing because the issue or CI failure requires a human decision.
    NeedsDecision,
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
            Self::NeedsDecision => "needs your decision",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
}

/// How long a pipeline's stage waits for the engineer's answer to a request its agent left to
/// them before it is stopped ([`Runner::time_out_request`]), decided by the owner on
/// 2026-12-20 (issue #271): long enough to come back to the desk, short enough that Autopilot
/// does not stall for hours on a question nobody sees.
pub(crate) const ANSWER_WAIT: Duration = Duration::from_mins(30);

/// What a stage stopped as nobody answered `request` within `waited` says.
fn unanswered(request: &OpenRequest, waited: Duration) -> String {
    let asked = match request.kind {
        RequestKind::Permission => "request to allow",
        RequestKind::Question => "question",
    };
    format!(
        "needs you: nobody answered its agent's {asked} \u{201c}{}\u{201d} within {}, so the \
         stage was stopped and the request cancelled. Retry runs it again",
        request.title,
        wait_words(waited)
    )
}

/// `wait` in words: minutes, or seconds when under one.
pub(crate) fn wait_words(wait: Duration) -> String {
    match wait.as_secs() {
        secs @ 0..60 => format!("{secs} s"),
        secs => format!("{} min", secs / 60),
    }
}

/// Counts an answer-wait timer as under way while it lives, which tests read.
#[cfg(test)]
struct TimerCount(Arc<std::sync::atomic::AtomicUsize>);

#[cfg(test)]
impl TimerCount {
    fn new(count: &Arc<std::sync::atomic::AtomicUsize>) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(Arc::clone(count))
    }
}

#[cfg(test)]
impl Drop for TimerCount {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A request the request callback was told of as asked ([`Runner::request_opened`]).
pub(super) struct Asked {
    request: OpenRequest,
    item: Option<(WorkKind, u64)>,
    /// Dropped as the request closes, which wakes its stage's timer, if it has one.
    _wake: Option<mpsc::Sender<()>>,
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
    /// The effort asked for, which a retry asks for again. A record written before there was a
    /// choice asks for none.
    #[serde(default, skip_serializing_if = "EffortChoice::asks_nothing")]
    pub(crate) effort: EffortChoice,
    /// The effort the stage's last run had in effect ([`Runner::stage_effort`]).
    #[serde(default, skip_serializing_if = "EffortRan::is_empty")]
    pub(crate) effort_ran: EffortRan,
    pub(crate) command: String,
    pub(crate) read_only: bool,
    pub(crate) diverse: bool,
    pub(crate) run_id: Option<String>,
    pub(crate) status: StageStatus,
    pub(crate) error: Option<String>,
    /// When the stage last began, in Unix seconds ([`PipelineRun::stamp_stages`]). `None` before
    /// it did, and for a record written before stages had times.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) started_at: Option<u64>,
    /// When it completed or failed, as `started_at`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ended_at: Option<u64>,
}

impl PipelineStageRecord {
    /// The agent the stage runs, with its model and effort.
    fn choice(&self) -> AgentChoice {
        AgentChoice {
            name: self.agent.clone(),
            command: self.command.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
        }
    }

    /// The stage as its lane resolved it.
    fn resolved(&self) -> ResolvedStage {
        ResolvedStage {
            kind: self.kind,
            label: self.label.clone(),
            tier: self.tier,
            agent: self.agent.clone(),
            model: self.model.clone(),
            read_only: self.read_only,
            diverse: self.diverse,
            choice: self.choice(),
        }
    }
}

/// A stage's run that a retry or a revised plan took the place of ([`PipelineRun::earlier_tries`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EarlierTry {
    pub(crate) run_id: String,
    /// The index of its stage in [`PipelineRun::stages`].
    pub(crate) stage: usize,
    /// Why its stage failed, when it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

/// Record of a PR review submitted to GitHub from Postil.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrSubmitted {
    /// The verdict GitHub took: a review of one's own pull request can only be a comment.
    pub(crate) verdict: PrReviewVerdict,
    /// The verdict asked for, so that the page can say why the one GitHub took differs from it.
    /// Records written before it was kept have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) requested: Option<PrReviewVerdict>,
    pub(crate) comments_count: usize,
    pub(crate) submitted_at: u64,
}

/// A pull request's title and text as an agent of the pipeline wrote them between marks in
/// its reply ([`crate::written::PULL_REQUEST`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullText {
    pub(crate) title: String,
    pub(crate) body: String,
}

/// The step Autopilot takes of itself when a pipeline it launched completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutopilotStep {
    /// Opens the draft pull request of an issue it built.
    Open,
    /// Pushes the fix of a pull request's failing checks to it.
    Push,
}

/// What came of that step ([`AutopilotStep`]), kept with the pipeline: taken once, and never
/// again for the same pipeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub(crate) enum AutopilotEnd {
    /// Being taken. One a load finds with no live Postil behind it was cut short
    /// ([`store::end_if_interrupted`]).
    UnderWay,
    /// The pull request was opened, or the fix pushed; or the engineer it asked ([`Self::Asks`])
    /// did so, or applied or discarded the work.
    Done,
    /// Not taken, and why: the work is left for the engineer as a pipeline of their own is.
    Left { why: String },
    /// Not taken until the engineer, who is told at once, has read what the work changes, and why:
    /// it is theirs to open or push then. Only this work waits; nothing else is held for it.
    Asks { why: String },
    /// Taken, and refused or failed, saying why.
    Failed { why: String },
}

/// Full persisted state of one Lane pipeline.
#[expect(
    clippy::struct_excessive_bools,
    reason = "persisted pipelines.json schema stores independent boolean flags"
)]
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
    /// The files whose changes its prompts leave out of that diff, or cut: what the page says the
    /// review was not given. `None` when they give all of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) diff_left_out: Option<lane::LeftOut>,
    pub(crate) human_gate: bool,
    pub(crate) use_memory: bool,
    pub(crate) status: PipelineStatus,
    /// Index in `stages` currently running or waiting at the gate.
    pub(crate) current_stage: usize,
    pub(crate) stages: Vec<PipelineStageRecord>,
    pub(crate) plan: Option<PlanDocument>,
    /// Whether the engineer changed `plan` ([`Runner::edit_pipeline_plan`]) since its judge last
    /// read it, or a planner wrote it: `plan_judge` is then of the plan as it was before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) plan_edited: bool,
    /// Whether the engineer changed `plan` by hand at all, judged again since or not: it is then
    /// their word, also where no gate asked for it ([`PipelineRun::plan_standing`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) plan_by_engineer: bool,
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
    /// The plan that feedback is about and its judge's critique, which a Revise takes off the
    /// pipeline: kept for the planner that plans again, a fresh agent that saw neither, and
    /// for a retry of its stage. Let go when a plan is approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) revised_plan: Option<RevisedPlan>,
    /// What the Hub's evaluation of the item said when the pipeline started, if it was fresh
    /// then: every stage's prompt quotes it under the task ([`lane::write_task_header`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) evaluation: Option<EvaluationNote>,
    /// What the issue it works on said when it started, for the page to tell one edited since.
    /// `None` where the Hub did not list it, and in a record written before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) issue_words: Option<IssueWords>,
    /// What was said on that issue when it started, or when the engineer last had it go on
    /// ([`Runner::talk_now`]): every stage's prompt quotes it under the task, as it does
    /// `evaluation`. `None` without `gh`, and in a record written before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) talk: Option<IssueTalk>,
    /// Up to when the comments its plan was made with go ([`IssueTalk::read_to`]), for the gate to
    /// tell of those made since. `None` where `talk` was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) plan_read_to: Option<u64>,
    pub(crate) findings: Vec<Finding>,
    pub(crate) memories: Vec<HubMemoryHit>,
    pub(crate) implement_run_id: Option<String>,
    /// Superseded run IDs (e.g. from prior Plan Gate revisions) kept so their logs aren't purged.
    pub(crate) history_run_ids: Vec<String>,
    /// The stage runs a retry or a revised plan took the place of, each with its stage and how
    /// it ended, so the page still names a run of `history_run_ids` by its stage and shows one
    /// whose stage failed as failed. A record written before it was kept has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) earlier_tries: Vec<EarlierTry>,
    /// Structured escalation when an Implement agent stopped to ask the engineer for a decision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) decision: Option<DecisionRequest>,
    pub(crate) pr_review_submitted: Option<PrSubmitted>,
    /// True when a `PullRequest` pipeline runs in writable "Fix & Ready" mode on the PR's head
    /// branch rather than read-only review mode.
    pub(crate) writable_pr: bool,
    /// True when a writable `PullRequest` pipeline was launched to resolve merge conflicts with
    /// the PR's base branch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) resolve_conflicts: bool,
    /// Pre-fetched commit OID of the PR's base branch when `resolve_conflicts` is true, so the
    /// sandboxed implementer can merge it locally without needing network credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) conflict_base_oid: Option<String>,
    /// PID of the Postil process that launched/owns this pipeline. With that process's owner
    /// lock ([`hold_owner_lock`]) it tells a pipeline still running in another window from one
    /// stranded by a crash, in [`load_pipelines`] and [`read_pipelines_summary`].
    pub(crate) owner_pid: Option<u32>,
    pub(crate) created_at: u64,
    /// The pull request's title and text as the latest of its writing stages that wrote them
    /// did (its judge and fixer over its implementer): what the pull request is opened with
    /// ([`Runner::pipeline_pr_text_with_changes`]). `None` when no stage wrote them, and for
    /// a pipeline from before agents were asked to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pull_text: Option<PullText>,
    /// The Autopilot rule that launched the pipeline; `None` for one an engineer started,
    /// and for every pipeline from before this was recorded. Such a pipeline's own end is
    /// followed by Autopilot's step ([`PipelineRun::autopilot_step`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) autopilot: Option<AutopilotRule>,
    /// What came of that step, once the pipeline completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) autopilot_end: Option<AutopilotEnd>,
    /// How the engineer's check of its work went, when its end was theirs to go on from
    /// ([`Runner::check_own_work`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) own_check: Option<OwnCheck>,
    /// The [`fingerprint`] of the file's copy as this process last read or wrote it: a file
    /// copy that no longer matches was changed by another process since, and a save takes it
    /// over this one's unless this process owns the pipeline ([`theirs_on_disk`]). Never
    /// stored.
    #[serde(skip)]
    pub(crate) seen: Option<u64>,
}

impl PipelineRun {
    /// The issue or pull request it works on.
    pub(super) fn item(&self) -> (WorkKind, u64) {
        (self.kind, self.number)
    }

    /// Whether it reviews a pull request and may change nothing.
    fn is_review(&self) -> bool {
        self.kind == WorkKind::PullRequest && !self.writable_pr
    }

    /// Whether it completed a review that was not posted.
    fn has_unposted_review(&self) -> bool {
        self.is_review()
            && self.status == PipelineStatus::Completed
            && self.pr_review_submitted.is_none()
    }

    /// Whether `run_id` is the run of its current stage.
    pub(super) fn is_on_run(&self, run_id: &str) -> bool {
        self.stages
            .get(self.current_stage)
            .is_some_and(|stage| stage.run_id.as_deref() == Some(run_id))
    }

    /// Whether Autopilot's step for it is being taken.
    fn step_under_way(&self) -> bool {
        self.autopilot_end == Some(AutopilotEnd::UnderWay)
    }

    /// Whether another Postil process has it at work. One whose owner is gone reads as stopped
    /// by then ([`Runner::follow_pipelines`]).
    pub(crate) fn runs_elsewhere(&self) -> bool {
        self.status == PipelineStatus::Running
            && self.owner_pid.is_some_and(|pid| pid != std::process::id())
    }

    /// Whether anything of it goes on that ends with the Postil it goes on in
    /// ([`mark_interrupted`]).
    fn under_way(&self) -> bool {
        let checked = self.own_check.as_ref();

        self.status == PipelineStatus::Running
            || self.step_under_way()
            || checked.is_some_and(|check| check.state == CheckState::UnderWay)
    }

    /// Whether its stages' agents get team memory, as decided when it started.
    fn team_memory(&self) -> TeamMemory {
        if self.use_memory {
            TeamMemory::On
        } else {
            TeamMemory::Off
        }
    }

    /// Fails the pipeline at its stage `index`, which says `why`.
    pub(super) fn fail_at(&mut self, index: usize, why: String) {
        self.status = PipelineStatus::Failed;
        let stage = &mut self.stages[index];
        stage.status = StageStatus::Failed;
        stage.error = Some(why);
    }

    /// The step Autopilot takes when the pipeline completes, if Autopilot launched it for a
    /// rule that promises one: a draft pull request for an issue it built, a push for a fix
    /// of failing checks. None for an engineer's pipeline, which stops for them.
    pub(crate) fn autopilot_step(&self) -> Option<AutopilotStep> {
        match (self.autopilot?, self.kind) {
            (AutopilotRule::ImplementEasyIssue, WorkKind::Issue) => Some(AutopilotStep::Open),
            (AutopilotRule::FixFailingCi, WorkKind::PullRequest) if self.writable_pr => {
                Some(AutopilotStep::Push)
            }
            _ => None,
        }
    }

    /// Whether the pipeline's thread is an untrusted one ([`Thread::untrusted`]): of a pull
    /// request, whose code others wrote, or launched by Autopilot, on words others may have
    /// written and with nobody watching.
    pub(super) fn is_untrusted(&self) -> bool {
        self.kind == WorkKind::PullRequest || self.autopilot.is_some()
    }

    /// Leaves the step of the pipeline, one Autopilot launched for a step, to the engineer once it
    /// asks for their decision, which makes the work theirs, whatever a Retry does later: a
    /// pipeline that runs to its end with no question marks its step under way in the save that
    /// completes it. Returns whether it was left now.
    fn leave_to_its_engineer(&mut self) -> bool {
        let left = self.autopilot_step().is_some() && self.autopilot_end.is_none();
        if left {
            let why = "it stopped for your decision".to_owned();
            self.autopilot_end = Some(AutopilotEnd::Left { why });
        }

        left
    }

    /// The pipeline, when `step` completed it with Autopilot's step left to the engineer: what
    /// Autopilot is told.
    fn left_when_done(&self, step: Step) -> Option<Box<Self>> {
        let left = matches!(step, Step::Done { .. })
            && matches!(self.autopilot_end, Some(AutopilotEnd::Left { .. }));

        left.then(|| Box::new(self.clone()))
    }

    /// The title of the pull request an issue's pipeline opens: the agent's when it wrote
    /// one, else the issue's, cut to fit beside the issue's number.
    fn pull_request_title(&self) -> String {
        let number = format!(" (#{})", self.number);
        let named = self
            .pull_text
            .as_ref()
            .map_or(self.title.as_str(), |text| text.title.as_str());
        let title = super::pull::title_within(
            review::one_line(named).trim_end(),
            super::pull::TITLE_LENGTH.saturating_sub(number.chars().count()),
        );

        format!("{title}{number}")
    }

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
            evaluation: self.evaluation.clone(),
            talk: self.talk.clone(),
        }
    }

    /// Takes stage `index`'s run off it for another try, keeping it in the history with the
    /// stage and how it ended ([`PipelineRun::earlier_tries`]). `failed` says the pipeline
    /// failed, as it was before the engineer's word: a stage stopped is marked failed too
    /// ([`PipelineRun::stop`]), and did not fail.
    fn set_aside_run(&mut self, index: usize, failed: bool) {
        let Some(stage) = self.stages.get_mut(index) else {
            return;
        };
        let Some(old_run) = stage.run_id.take() else {
            return;
        };

        let error = (failed && stage.status == StageStatus::Failed)
            .then(|| stage.error.clone().unwrap_or_default());

        if !self.history_run_ids.contains(&old_run) {
            self.history_run_ids.push(old_run.clone());
        }

        if !self.earlier_tries.iter().any(|done| done.run_id == old_run) {
            self.earlier_tries.push(EarlierTry {
                run_id: old_run,
                stage: index,
                error,
            });
        }
    }

    /// Takes up `talk`, what [`Runner::talk_now`] read, for the stages to come: `plans` when its
    /// plan is made with it.
    fn hear(&mut self, talk: Option<IssueTalk>, plans: bool) {
        let Some(talk) = talk else { return };

        if plans {
            self.plan_read_to = Some(talk.read_to());
        }
        self.talk = Some(talk);
    }

    /// The stage a retry starts at: the one that failed, or else the one it stopped at.
    fn retried_stage(&self) -> usize {
        self.stages
            .iter()
            .position(|stage| stage.status == StageStatus::Failed)
            .unwrap_or(self.current_stage)
            .min(self.stages.len().saturating_sub(1))
    }

    /// Whether stage `index` makes the plan.
    fn plans_at(&self, index: usize) -> bool {
        self.stages
            .get(index)
            .is_some_and(|stage| stage.kind == StageKind::Plan)
    }

    /// Whether an implementer ever started on the plan, which is then no longer the engineer's to
    /// change: what the thread holds was made from it.
    fn build_began(&self) -> bool {
        let implements = |index: usize| {
            let stage = self.stages.get(index);
            stage.is_some_and(|stage| stage.kind == StageKind::Implement)
        };
        let runs_now = self
            .stages
            .iter()
            .any(|stage| stage.kind == StageKind::Implement && stage.run_id.is_some());

        runs_now
            || self.implement_run_id.is_some()
            || self.earlier_tries.iter().any(|done| implements(done.stage))
    }

    /// The pipeline's stages with those from `from` on that did not complete given to agents
    /// `settings` has turned on: a stage's own while it is, started with the command it has
    /// there now, or else the one a new start of the lane takes for that stage beside those that
    /// stay ([`lane::resolve_beside`]), with its model and effort. `authors` and `installed` are as
    /// for [`lane::resolve_review_stages`].
    ///
    /// # Errors
    ///
    /// Those of [`Settings::choice`] and [`lane::resolve_beside`]: [`Error::BadRequest`]
    /// when a stage needs another agent and none is turned on.
    fn restaff(
        &self,
        from: usize,
        settings: &Settings,
        authors: &[AgentChoice],
        installed: lane::Installed<'_>,
    ) -> Result<Vec<PipelineStageRecord>> {
        let mut stages = self.stages.clone();
        let mut kept = Vec::new();
        for (index, stage) in stages.iter_mut().enumerate() {
            let is_left = index >= from && stage.status != StageStatus::Completed;
            if is_left && !settings.is_enabled(&stage.agent) {
                continue;
            }

            if is_left {
                stage.command = settings.choice(&stage.agent, stage.model.clone())?.command;
            }
            kept.push(stage.resolved());
        }

        if kept.len() == stages.len() {
            return Ok(stages);
        }

        let lane_stages = self.lane_stages(settings, authors, &kept, installed)?;
        for stage in &mut stages {
            if kept.iter().any(|kept| kept.label == stage.label) {
                continue;
            }

            let chosen = lane_stages
                .iter()
                .find(|chosen| chosen.label == stage.label)
                .or_else(|| lane_stages.iter().find(|chosen| chosen.kind == stage.kind));
            let (choice, tier, diverse) = if let Some(chosen) = chosen {
                (chosen.choice.clone(), chosen.tier, chosen.diverse)
            } else {
                let choice = settings.default_agent()?;
                let tier = lane::tier_of(settings, &choice, stage.tier);
                (
                    settings.for_job(choice, stage.kind.effort_job()),
                    tier,
                    false,
                )
            };
            stage.agent = choice.name;
            stage.model = choice.model;
            stage.command = choice.command;
            stage.effort = choice.effort;
            stage.tier = tier;
            stage.diverse = diverse;
        }

        // One that stays may check another agent than before.
        for index in from.max(1)..stages.len() {
            let (before, rest) = stages.split_at_mut(index);
            let stage = &mut rest[0];
            let mut checked = before
                .iter()
                .filter(|other| stage.kind.checks(other.kind) && other.kind != stage.kind);
            if let Some(checked) = checked.next_back() {
                stage.diverse = stage.agent != checked.agent || stage.model != checked.model;
            }
        }

        Ok(stages)
    }

    /// The stages a new start of the pipeline's lane has under `settings` beside those `kept`. A
    /// custom lane does not say which one it was based on, but its stages do: only Hard plans,
    /// and only Hard, its plan approved and gone, has two reviewers.
    fn lane_stages(
        &self,
        settings: &Settings,
        authors: &[AgentChoice],
        kept: &[ResolvedStage],
        installed: lane::Installed<'_>,
    ) -> Result<Vec<ResolvedStage>> {
        let count = |kind| {
            self.stages
                .iter()
                .filter(|stage| stage.kind == kind)
                .count()
        };
        let template = match self.lane {
            Lane::Custom if count(StageKind::Plan) > 0 || count(StageKind::ReviewPropose) > 1 => {
                Lane::Hard
            }
            Lane::Custom if self.stages.len() == 1 => Lane::Easy,
            Lane::Custom => Lane::Middle,
            lane => lane,
        };
        let kind = if self.writable_pr {
            WorkKind::Issue
        } else {
            self.kind
        };

        lane::resolve_beside(settings, template, kind, authors, kept, installed)
    }

    /// Every run id the pipeline holds: its own (its thread's first run), those of its
    /// history, and its stages'.
    pub(super) fn run_ids(&self) -> impl Iterator<Item = &str> {
        let stages = self.stages.iter().filter_map(|st| st.run_id.as_deref());
        std::iter::once(self.id.as_str())
            .chain(self.history_run_ids.iter().map(String::as_str))
            .chain(stages)
    }

    /// The run a follow-up of the pipeline follows, while none does yet: its implementation,
    /// before any later review stage. The page goes by the same rule (`pipelineTailId`,
    /// ui/work-tree-pipeline.js): two follow-ups of two stages would fork the thread.
    pub(super) fn tail_run(&self) -> &str {
        self.implement_run_id
            .as_deref()
            .or_else(|| self.stages.iter().rev().find_map(|st| st.run_id.as_deref()))
            .unwrap_or(&self.id)
    }

    /// The run of the stage that did the pipeline's work, never a planner's.
    fn implementer_run(&self) -> Option<&str> {
        self.implement_run_id.as_deref().or_else(|| {
            self.stages
                .iter()
                .rev()
                .find(|s| s.kind == StageKind::Implement && s.status == StageStatus::Completed)
                .and_then(|s| s.run_id.as_deref())
        })
    }

    /// The runs of the pipeline's work: the implementer's, from its first try on, as a retry goes
    /// on in the same worktree, and every one after it.
    fn work_runs(&self) -> Vec<String> {
        let Some(implementer) = self.implementer_run().and_then(run_number) else {
            return Vec::new();
        };

        let implements = |index: usize| {
            let stage = self.stages.get(index);
            stage.is_some_and(|stage| stage.kind == StageKind::Implement)
        };
        let first = self
            .earlier_tries
            .iter()
            .filter(|done| implements(done.stage))
            .filter_map(|done| run_number(&done.run_id))
            .fold(implementer, u64::min);
        let later = self.run_ids().filter_map(run_number);
        let numbers: BTreeSet<u64> = later
            .filter(|number| *number > first)
            .chain([first, implementer])
            .collect();

        numbers
            .into_iter()
            .map(|number| format!("R{number}"))
            .collect()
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

    /// Makes stage `index` the current one, about to run. It loses the times of an earlier try,
    /// which may have a start and no end: one Postil died in has none, as nobody knows it. An
    /// implementer's stage also lets go of the pull request text written before it.
    fn begin_stage(&mut self, index: usize) {
        self.current_stage = index;

        let stage = &mut self.stages[index];
        // An implementer that starts again writes its pull request again: what an earlier
        // try wrote was of work that is not the thread's.
        if stage.kind == StageKind::Implement {
            self.pull_text = None;
        }

        stage.status = StageStatus::Running;
        stage.error = None;
        stage.effort_ran = EffortRan::default();
        stage.started_at = None;
        stage.ended_at = None;
    }

    /// Brings the stages' times in line with their statuses at `now`: a stage now running that
    /// has no start, or an end from its last try, begins; one that began and is now over ends;
    /// one that waits has neither. Run as the pipelines are saved, which every change of a
    /// stage does. One that is over with no start is from before stages had times: it keeps
    /// none.
    fn stamp_stages(&mut self, now: u64) {
        for stage in &mut self.stages {
            match stage.status {
                StageStatus::Running => {
                    if stage.started_at.is_none() || stage.ended_at.is_some() {
                        stage.started_at = Some(now);
                        stage.ended_at = None;
                    }
                }
                StageStatus::Completed | StageStatus::Failed => {
                    // Not before its start, should the clock have been set back since.
                    if let Some(began) = stage.started_at {
                        stage.ended_at.get_or_insert(now.max(began));
                    }
                }
                StageStatus::Pending | StageStatus::Skipped => {
                    stage.started_at = None;
                    stage.ended_at = None;
                }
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

        if next >= self.stages.len() {
            self.status = PipelineStatus::Completed;

            return Step::Done {
                read_only: self.stages.iter().all(|s| s.read_only),
            };
        }

        self.begin_stage(next);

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

    /// The task as one who did not implement it reads it: the item, the approved plan and
    /// proposals, and the engineer's instructions ([`lane::issue_review_task`]). The reviewers
    /// read it, and a fresh agent that follows up on the pipeline's thread: never the
    /// implementer's prompt, whose instructions to edit and to recall memory are not theirs,
    /// and whose memory block would come twice.
    ///
    /// A plan is the work's once the pipeline implements it. Before that (one that failed or was
    /// stopped while it planned) the pipeline holds a plan it never went by and proposals ticked
    /// by default: neither is told.
    fn review_task(&self) -> String {
        let implemented = self.implement_run_id.is_some();
        let accepted = if implemented {
            self.accepted_proposal_items()
        } else {
            Vec::new()
        };
        lane::issue_review_task(
            &self.task_context(None),
            &lane::ImplementInputs {
                lane: self.lane,
                plan: self.plan.as_ref().filter(|_| implemented),
                plan_standing: self.plan_standing(),
                accepted_proposals: &accepted,
                extra_instructions: self.extra_instructions.as_deref(),
                ci_context: self.ci_context.as_deref(),
                with_team_memory_hint: false,
                resolve_conflicts: false,
                conflict_base_oid: None,
                writes_pull_request: false,
            },
        )
    }

    /// Refuses a follow-up on the pipeline's thread while the pipeline is under way.
    ///
    /// # Errors
    ///
    /// [`Error::PipelineConflict`] while it runs, and while it waits at its Plan Gate.
    pub(super) fn refuse_follow_up(&self) -> Result<()> {
        let why = match self.status {
            PipelineStatus::Running => "is still running: follow up once its stages have ended",
            PipelineStatus::AwaitingGate => {
                "waits at its Plan Gate: approve the plan there, or send it back with Revise"
            }
            PipelineStatus::NeedsDecision
            | PipelineStatus::Completed
            | PipelineStatus::Failed
            | PipelineStatus::Stopped => return Ok(()),
        };
        Err(Error::PipelineConflict(format!(
            "pipeline {} {why}",
            self.id
        )))
    }

    /// Whose word the pipeline's plan is. An engineer approved it at the Plan Gate, which follows
    /// the plan's judge, or in Planning Mode, whose plan leaves the pipeline no stage that
    /// plans. With the gate off, the plan goes to the implementer unseen, unless the engineer
    /// changed it by hand once its lane had failed.
    fn plan_standing(&self) -> PlanStanding {
        if self.plan.is_none() {
            return PlanStanding::NoPlan;
        }

        let has = |kind| self.stages.iter().any(|stage| stage.kind == kind);
        let gated = self.human_gate && has(StageKind::PlanJudge);

        if !has(StageKind::Plan) || gated || self.plan_by_engineer {
            PlanStanding::Approved
        } else {
            PlanStanding::Unapproved
        }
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

/// Per-stage agent, model and effort override sent when launching a customized lane roster.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StageOverride {
    pub(crate) agent: String,
    #[serde(default)]
    pub(crate) model: Option<String>,
    /// An exact effort level; none leaves the stage to its job's word.
    #[serde(default)]
    pub(crate) effort: Option<String>,
}

/// What an issue said on GitHub as its pipeline started, where the pipeline's own title and body
/// are other words, such as its plan's: `None` where they are the same.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IssueWords {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) body: Option<String>,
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
    /// When true together with `writable_pr`, Postil merges the PR's base branch into the PR
    /// branch before the implementing stage, which resolves the conflicts (never rebasing).
    #[serde(default)]
    pub(crate) resolve_conflicts: bool,
    /// Set by the server, never read from a request ([`Runner::resolve_conflicts`]): the run
    /// is the lane's implementing stage alone, which resolves the conflicts and verifies,
    /// with none of the lane's planning or reviewing stages.
    #[serde(skip)]
    pub(crate) conflicts_only: bool,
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
    /// Set by the server from the Hub's own item, never read from a request: see
    /// [`PipelineRun::evaluation`].
    #[serde(skip)]
    pub(crate) evaluation: Option<EvaluationNote>,
    /// Set as `evaluation` is: see [`PipelineRun::issue_words`].
    #[serde(skip)]
    pub(crate) issue_words: Option<IssueWords>,
    /// Set by the server when Autopilot starts the pipeline, never read from a request: see
    /// [`PipelineRun::autopilot`].
    #[serde(skip)]
    pub(crate) autopilot: Option<AutopilotRule>,
}

/// Converts resolved lane stages into persisted initial stage records (stage 0 running).
fn initial_stage_records(resolved: &[lane::ResolvedStage]) -> Vec<PipelineStageRecord> {
    resolved
        .iter()
        .enumerate()
        .map(|(index, s)| PipelineStageRecord {
            index,
            kind: s.kind,
            label: s.label.clone(),
            tier: s.tier,
            agent: s.agent.clone(),
            model: s.model.clone(),
            effort: s.choice.effort.clone(),
            effort_ran: EffortRan::default(),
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
            started_at: None,
            ended_at: None,
        })
        .collect()
}

/// Resolved starting state for a pull request pipeline.
struct PrStartTarget {
    diff: Arc<str>,
    head_oid: Option<String>,
    fork: String,
    conflict_base_oid: Option<String>,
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

/// Request payload to change a pipeline's plan by hand (`POST /api/lane/plan/edit`).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct EditPlanRequest {
    pub(crate) pipeline: String,
    /// The plan as the page showed it when the edit began: one that changed since is not written
    /// over unseen.
    pub(crate) was: PlanDocument,
    pub(crate) plan: PlanDocument,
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

mod store;

#[cfg(test)]
use store::load_pipelines;
pub(super) use store::step_interrupted;
#[cfg(test)]
use store::{
    OWNER_LOCK_RETRY, hold_owner_lock, other_owner_alive, owner_lock_file, save_pipelines,
    save_pipelines_dropping,
};
pub(crate) use store::{OwnerLock, discard_persisted_gate, read_pipelines_summary};
pub(super) use store::{
    OwnerLockFailure, RunsOnDisk, load_pipelines_with_stamp, shared_owner_lock,
};
use store::{
    PipelinesFile, fingerprint, mark_interrupted, newest_first, pipeline_diff_file,
    pipelines_lock_file, pr_diff_of, remember_reviewed_heads, remove_pipeline_diffs, runs_in,
    save_pipelines_dropping_stamped, save_pipelines_stamped,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StageOutcome {
    Continue,
    PauseAtGate,
    NeedsDecision,
    Failed,
}

/// Why a stage whose turn did not end well failed: the run's own account when it has one (a
/// read-only stage whose edits were put back says so, and which files), else the refusal its
/// agent stopped on, when it ended its turn on one (Grok does, issue #295).
fn stage_failure(
    failure: Option<String>,
    denied: Option<&DeniedPermission>,
    read_only: bool,
) -> String {
    failure
        .or_else(|| {
            denied.map(|denied| format!("the agent stopped after {}", denied.describe(read_only)))
        })
        .unwrap_or_else(|| "stage did not complete cleanly".to_owned())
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

/// A run's turn that ended in a pipeline's thread, as [`Runner::advance_pipeline`] read it.
struct EndedTurn {
    /// The run's id.
    id: String,
    reply: String,
    failure: Option<String>,
    ended_well: bool,
    read_only: bool,
    /// Whether it was a follow-up that could write.
    writable_follow_up: bool,
    /// The call refused last, when its agent said nothing after it.
    denied: Option<DeniedPermission>,
    pull_text: Option<PullText>,
    /// Why it implemented nothing ([`Runner::unimplemented`]).
    unimplemented: Option<String>,
    /// The effort it had in effect.
    effort: EffortRan,
    /// Why its pipeline may not go on, when it waited for this turn's answer
    /// ([`Runner::refuse_going_on`]).
    refused: Option<Error>,
}

impl EndedTurn {
    /// Whether it may be the engineer's answer to `pipeline`'s decision, carried out.
    fn answers(&self, pipeline: &PipelineRun) -> bool {
        pipeline.status == PipelineStatus::NeedsDecision
            && self.ended_well
            && self.writable_follow_up
    }
}

/// A turn that may answer a decision being taken in ([`Runner::taking_answer`]).
pub(super) struct TakingAnswer {
    runner: Arc<Runner>,
    id: String,
}

impl Drop for TakingAnswer {
    fn drop(&mut self) {
        self.runner.answer_taken(&self.id);
    }
}

/// What the end of a turn changed in its thread's pipeline.
enum Settled {
    /// Nothing.
    Unchanged,
    /// The pipeline, with no stage to carry on from. Holds the pipeline when it is left to its
    /// engineer now, which Autopilot is told.
    Changed(Option<Box<PipelineRun>>),
    /// The end of its current stage, or the engineer's answer it waited for, and what follows.
    /// Holds the pipeline as [`Settled::Changed`] does.
    Stage(Step, Option<Box<PipelineRun>>),
}

/// Takes in the reply of the current stage of `pipeline`, whose run `ended_id` ended its turn
/// well, and returns what follows; a stage that failed has its error set. `denied` is the call
/// refused last, when its agent said nothing after it.
fn evaluate_stage_turn(
    pipeline: &mut PipelineRun,
    ended_id: &str,
    reply_text: &str,
    is_read_only: bool,
    denied: Option<&DeniedPermission>,
) -> StageOutcome {
    let current = pipeline.current_stage;
    if reply_text.trim().is_empty() && (denied.is_some() || is_read_only) {
        let message = match denied {
            Some(denied) => format!(
                "agent ended without replying after {} — click Retry to run again",
                denied.describe(is_read_only)
            ),
            None => "agent ended its turn without replying — click Retry to run again".to_owned(),
        };
        pipeline.stages[current].error = Some(message);

        return StageOutcome::Failed;
    }

    if is_read_only
        && pipeline.stages[current].kind == StageKind::ReviewJudge
        && let Some(denied) = denied
        && lane::parse_verdicts(reply_text).is_empty()
    {
        // A read-only Synthesis Judge that emitted a short preamble before calling a blocked tool
        // and then aborted without verdicts must fail instead of silently completing the PR review.
        pipeline.stages[current].error = Some(format!(
            "agent ended without finishing the review after {} — click Retry to run again",
            denied.describe(true)
        ));

        return StageOutcome::Failed;
    }

    let outcome = apply_stage_output(pipeline, current, ended_id, reply_text);
    if outcome == StageOutcome::Failed
        && let Some(denied) = denied
    {
        pipeline.stages[current].error = Some(format!(
            "agent ended without a valid response after {} — click Retry to run again",
            denied.describe(is_read_only)
        ));
    }

    outcome
}

/// Takes what stage `current` of `pipeline` answered into the pipeline, and returns what
/// follows; a reply that cannot be read fails the stage, with its error set.
fn apply_stage_output(
    pipeline: &mut PipelineRun,
    current: usize,
    ended_id: &str,
    reply_text: &str,
) -> StageOutcome {
    take_stage_output(pipeline, current, ended_id, reply_text).unwrap_or_else(|why| {
        pipeline.stages[current].error = Some(why);
        StageOutcome::Failed
    })
}

/// [`apply_stage_output`], with why the stage failed as the error.
fn take_stage_output(
    pipeline: &mut PipelineRun,
    current: usize,
    ended_id: &str,
    reply_text: &str,
) -> std::result::Result<StageOutcome, String> {
    let agent = pipeline.stages[current].agent.clone();
    let unreadable = |why: String| {
        format!(
            "{agent} answered, but not in the form Postil can read, so nothing of it is used: \
             Retry asks again. (What was wrong: {why}.)"
        )
    };

    match pipeline.stages[current].kind {
        StageKind::Plan => {
            pipeline.plan_reply = Some(reply_text.to_owned());
            pipeline.plan = Some(lane::parse_plan(reply_text).map_err(unreadable)?);
            pipeline.plan_edited = false;
            pipeline.plan_by_engineer = false;

            Ok(StageOutcome::Continue)
        }
        StageKind::PlanJudge => {
            let judged = lane::parse_plan_judge(reply_text).map_err(unreadable)?;
            // Default-select `must` and `should` proposals for convenience at the gate.
            pipeline.accepted_proposals = judged
                .proposals
                .iter()
                .filter(|p| p.priority != "optional")
                .map(|p| p.id.clone())
                .collect();
            pipeline.plan_judge = Some(judged);
            pipeline.plan_edited = false;

            Ok(if pipeline.human_gate {
                StageOutcome::PauseAtGate
            } else {
                StageOutcome::Continue
            })
        }
        StageKind::Implement => {
            pipeline.implement_run_id = Some(ended_id.to_owned());
            let Some(asked) = lane::parse_decision_request(reply_text) else {
                return Ok(StageOutcome::Continue);
            };
            pipeline.decision = Some(asked);

            Ok(StageOutcome::NeedsDecision)
        }
        StageKind::ReviewPropose => {
            let mem_block = pipeline.memory_block();
            let next_num = pipeline.findings.len() + 1;
            let found = review::findings_in(reply_text, next_num, &mem_block)?;
            pipeline.findings.extend(found);

            Ok(StageOutcome::Continue)
        }
        StageKind::ReviewJudge => {
            if pipeline.stage_work() == WorkKind::Issue
                && let Some(problem) = unjudged(&pipeline.findings, reply_text)
            {
                return Err(problem);
            }

            let mut verdicts = lane::parse_verdicts(reply_text);
            if pipeline.is_review() {
                // A judge that only reads: what it rejected is not worth posting.
                pipeline.findings.retain(|finding| {
                    verdicts
                        .get(&finding.id.to_ascii_uppercase())
                        .is_none_or(|verdict| verdict.word == Ruling::Accepted)
                });
            } else {
                // A judge that fixes: each finding keeps its ruling, so the page does not offer
                // to fix again what the judge already fixed or turned down.
                for finding in &mut pipeline.findings {
                    finding.verdict = verdicts.remove(&finding.id.to_ascii_uppercase());
                }
            }

            Ok(StageOutcome::Continue)
        }
    }
}

/// Why an issue's judge, whose turn ended well, judged nothing: it was given `findings` and no
/// line of its `reply` names one of them beside a verdict ([`judges`]). A judge that could not
/// see the findings (a prompt its agent cut short, 2026-12-09) or that stopped to ask says so
/// in its reply and changes nothing; marked completed, the pipeline would offer its unreviewed
/// work as reviewed. `None` when there were no findings to judge, or it judged at least one: a
/// verdict line missed here for another finding is not worth failing the stage over.
fn unjudged(findings: &[Finding], reply: &str) -> Option<String> {
    if findings.is_empty() || findings.iter().any(|finding| judges(reply, &finding.id)) {
        return None;
    }

    let start: String = review::one_line(reply.trim()).chars().take(200).collect();

    Some(format!(
        "the judge gave no verdict on any of the {} findings, so none was applied; its reply \
         begins: {start}",
        findings.len()
    ))
}

/// Whether the turn of run `ended` that just ended in `pipeline`'s thread is one that
/// implements: its current stage, an implementer's, or a writable follow-up that answers the
/// decision its implementer asked for.
fn implements(pipeline: &PipelineRun, ended: &str, writable_follow_up: bool) -> bool {
    match pipeline.status {
        PipelineStatus::Running => {
            pipeline.is_on_run(ended)
                && pipeline.stages[pipeline.current_stage].kind == StageKind::Implement
        }
        PipelineStatus::NeedsDecision => {
            writable_follow_up && pipeline.implement_run_id.as_deref() != Some(ended)
        }
        _ => false,
    }
}

/// How many characters of an implementer's reply its stage quotes.
const QUOTED_REPLY: usize = 200;

/// What a stage says of an implementer whose turn ended well and `left` nothing a pull
/// request of `kind` work would hold ("left no commit"): what cannot be done with it, the
/// tool call Postil turned down last (`refused`) when its turn ended on that, and the start
/// of its `reply`, since one that only described the change, or asked its question without
/// the `needsDecision` block, says so there. The point comes first: the timeline shows the
/// start of a stage's error.
fn nothing_implemented(left: &str, kind: WorkKind, reply: &str, refused: Option<&str>) -> String {
    let nothing = match kind {
        WorkKind::Issue => "nothing to open a pull request from",
        WorkKind::PullRequest => "nothing to push to the pull request",
    };

    let said = reply_begins(reply);
    let after = refused.map_or_else(String::new, |refused| format!(" (after {refused})"));

    format!("the implementer {left}: {nothing}{after} — Retry runs it again; {said}")
}

/// The error of an implementer that stopped to ask for a decision in a block Postil cannot
/// read ([`lane::Escalation::Unreadable`], `why`): it asked, so it is no implementer that left
/// nothing. The point first, as [`nothing_implemented`] has it, then why and the start of its
/// reply, which holds what it asked.
fn unreadable_decision(why: &str, reply: &str) -> String {
    format!(
        "the implementer asked for your decision in a block Postil cannot read — Retry runs \
         it again; {why}; {}",
        reply_begins(reply)
    )
}

/// The start of `reply` on one line, as an implementer's error quotes it.
fn reply_begins(reply: &str) -> String {
    let reply = review::one_line(reply.trim());
    if reply.is_empty() {
        return "it gave no reply".to_owned();
    }

    let start: String = reply.chars().take(QUOTED_REPLY).collect();
    let cut = if reply.chars().count() > QUOTED_REPLY {
        "…"
    } else {
        ""
    };

    format!("its reply begins: {start}{cut}")
}

/// Whether a line of `reply` gives finding `id` (`F1`) a verdict: names it, as a word of its
/// own, and says accepted or rejected. Looser than the `F1: accepted` the judge is asked for,
/// which [`lane::parse_verdicts`] reads: a judge that did the work and wrote its verdicts as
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

/// An edit of the plan: whenever no stage is at work on it.
const AT_REST: Wanted = Wanted {
    statuses: &[
        PipelineStatus::AwaitingGate,
        PipelineStatus::Failed,
        PipelineStatus::Stopped,
    ],
    refusal: "is not at rest before its build: its plan cannot be changed now",
};

/// Refuses that `pipeline` runs while another of `map` is active for its issue or pull request, or
/// one is `starting` for it.
///
/// # Errors
///
/// [`Error::PipelineActive`], saying which.
fn refuse_beside_another(
    map: &HashMap<String, PipelineRun>,
    starting: &HashSet<(WorkKind, u64)>,
    pipeline: &PipelineRun,
) -> Result<()> {
    let key = pipeline.item();
    if starting.contains(&key) {
        return Err(starting_already(key.1));
    }

    let other = map
        .values()
        .find(|other| other.id != pipeline.id && other.item() == key && other.status.is_active());

    other.map_or(Ok(()), |other| Err(held_by(other, key.1)))
}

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
/// based on, for an issue's work when `writable_pr`; each with the agent, model and effort the
/// request names in its place, when it names any. A review of a pull request `authors` wrote
/// prefers other agents ([`lane::resolve_review_stages`]), of those only ones that can start
/// from the search path `agents` found; the agents a request names are run as named.
///
/// # Errors
///
/// Those of [`lane::resolve_stages`] and of [`Settings::choice`], and [`Error::BadRequest`]
/// when the request names agents for another number of stages than the lane has.
fn stages_to_start(
    settings: &Settings,
    request: &StartPipelineRequest,
    writable_pr: bool,
    authors: &[AgentChoice],
    agents: &crate::agents::Scanner,
) -> Result<Vec<ResolvedStage>> {
    let search_path = agents.wait();
    let installed = |choice: &AgentChoice| crate::agents::is_installed(choice, &search_path);
    let template_lane = match request.lane {
        Lane::Custom => request
            .base_lane
            .filter(|base| *base != Lane::Custom)
            .unwrap_or(Lane::Middle),
        lane => lane,
    };

    let stage_kind = if writable_pr {
        WorkKind::Issue
    } else {
        request.kind
    };
    let mut resolved =
        lane::resolve_review_stages(settings, template_lane, stage_kind, authors, &installed)?;
    if request.conflicts_only {
        // The lane says which agent implements; its other stages are not run.
        resolved.retain(|stage| stage.kind == StageKind::Implement);
        resolved.truncate(1);

        return Ok(resolved);
    }

    if request.approved_plan.is_some() && stage_kind == WorkKind::Issue {
        let plans =
            |stage: &ResolvedStage| matches!(stage.kind, StageKind::Plan | StageKind::PlanJudge);
        // A lane that only plans keeps its stages.
        if !resolved.iter().all(plans) {
            resolved.retain(|stage| !plans(stage));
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

        crate::effort::check_level(ov.effort.as_deref()).map_err(Error::BadRequest)?;
        let word = settings.effort_word(stage.kind.effort_job());
        stage.choice = AgentChoice {
            effort: EffortChoice::picked_or(ov.effort.as_deref(), word),
            ..choice
        };
    }

    for idx in 1..resolved.len() {
        let prev = &resolved[idx - 1];
        resolved[idx].diverse =
            resolved[idx].agent != prev.agent || resolved[idx].model != prev.model;
    }

    Ok(resolved)
}

/// The run of stage `index` of `pipeline`, which it has, to launch in `place`.
fn stage_run(pipeline: &PipelineRun, index: usize, memory: TeamMemory, place: Place) -> NewRun {
    let stage = &pipeline.stages[index];

    NewRun {
        stage_read_only: stage.read_only,
        skill_task: Some(skills::for_pipeline_stage(
            pipeline.stage_work(),
            stage.kind,
            stage.read_only,
        )),
        untrusted_checkout: pipeline.is_untrusted(),
        read_only_sandbox: pipeline.kind == WorkKind::Issue
            && stage.read_only
            && matches!(stage.kind, StageKind::Plan | StageKind::PlanJudge),
        ..NewRun::new(stage.choice(), memory, Origin::Notes, place)
    }
}

/// The runs in `dir` whose log names no note and that are no analysis or planning turn: every
/// stage of a pipeline is among them.
fn runs_without_notes(dir: &Path) -> Vec<String> {
    run_numbers(dir)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|number| read_header(&log_file(dir, &format!("R{number}"))).ok())
        .filter(|header| {
            header.notes.is_empty() && header.analysis.is_none() && header.plan.is_none()
        })
        .map(|header| header.id)
        .collect()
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

    /// Whether a pipeline for issue or pull request `number` (of `kind`) is active, in this
    /// window or another, as `pipelines.json` holds it: a start of one for it would be refused
    /// ([`Error::PipelineActive`]).
    pub(crate) fn holds_item(&self, kind: WorkKind, number: u64) -> bool {
        self.refuse_if_active_in_file((kind, number), None).is_err()
    }

    /// Whether any pipeline for issue or pull request `number` (of `kind`), in this window or
    /// another, did not fail, as `pipelines.json` holds it: under way, waiting at its gate or
    /// for a decision, completed (its pull request opened or not), or stopped by the engineer.
    /// One that failed did nothing to keep.
    pub(crate) fn worked_on(&self, kind: WorkKind, number: u64) -> bool {
        read_pipelines_summary(&self.repo.pipelines_file())
            .iter()
            .any(|p| p.item() == (kind, number) && p.status != PipelineStatus::Failed)
    }

    /// Whether a fix of pull request `number`'s failing checks may still push a new commit: a
    /// pipeline that fixes them is under way, in this window or another, or ended at `head`
    /// with commits its thread has not pushed yet. One that ended with nothing to push, failed
    /// or stopped, or whose commits were pushed or let go of, pushes no more.
    pub(crate) fn ci_fix_under_way(&self, number: u64, head: Option<&str>) -> bool {
        self.refresh_pipelines();

        let fixes: Vec<(String, bool)> = self.with_pipelines(|list| {
            list.iter()
                .filter(|p| {
                    p.item() == (WorkKind::PullRequest, number)
                        && p.writable_pr
                        && !p.resolve_conflicts
                        && p.ci_context.is_some()
                })
                .filter(|p| {
                    p.status.is_active()
                        || (p.status == PipelineStatus::Completed
                            && head.is_some()
                            && p.head_oid.as_deref() == head)
                })
                .map(|p| (p.id.clone(), p.status.is_active()))
                .collect()
        });
        if fixes.iter().any(|&(_, active)| active) {
            return true;
        }

        !fixes.is_empty()
            && thread::all(&self.repo).is_ok_and(|threads| {
                threads.iter().any(|thread| {
                    fixes.iter().any(|(id, _)| *id == thread.id)
                        && Self::has_unapplied_or_unpushed(thread)
                })
            })
    }

    /// The agents that wrote pull request `number` (at `url`), when Postil opened it from a
    /// thread of this repository ([`thread::that_opened`]): those of every stage of the
    /// thread's pipeline that writes (the implementer's, and a judge's that applies findings),
    /// or, for a thread no pipeline names any more or that none made, of each run of its first
    /// run's chain of follow-ups that could write (not a planner's, which only reads). Empty for
    /// a pull request Postil did not open, or whose writers cannot be read.
    pub(crate) fn pr_authors(&self, number: u64, url: &str) -> Vec<AgentChoice> {
        let Some(thread) = thread::that_opened(&self.repo, number, url) else {
            return Vec::new();
        };

        self.refresh_pipelines();

        let mut authors: Vec<AgentChoice> = Vec::new();
        let mut add = |choice: AgentChoice| {
            if !authors.contains(&choice) {
                authors.push(choice);
            }
        };
        if let Some(pipeline) = self.pipeline_or_on_disk(&thread.id) {
            for stage in pipeline.stages.iter().filter(|stage| !stage.read_only) {
                add(stage.choice());
            }
        } else {
            for agent in self.writers_of_thread(&thread.id) {
                add(AgentChoice {
                    name: agent,
                    command: String::new(),
                    model: None,
                    effort: EffortChoice::default(),
                });
            }
        }

        authors
    }

    /// The agents of the runs of thread `first` that could write: `first` and the follow-ups
    /// chained to it ([`Runner::thread_tip`] walks the same chain), save the read-only ones.
    fn writers_of_thread(&self, first: &str) -> Vec<String> {
        let Ok(first_number) = checked_run_number(first) else {
            return Vec::new();
        };

        let dir = self.repo.runs_dir();
        let mut numbers = run_numbers(&dir).unwrap_or_default();
        numbers.retain(|&n| n > first_number);
        numbers.sort_unstable();

        let mut writers = Vec::new();
        let mut tip = first.to_owned();
        let mut header = self.header_by_id(first).ok();
        let mut later = numbers.into_iter();
        while let Some(run) = header.take() {
            if !run.read_only {
                writers.push(run.agent.clone());
            }
            header = later.by_ref().find_map(|n| {
                read_header(&log_file(&dir, &format!("R{n}")))
                    .ok()
                    .filter(|next| next.follow_up.as_ref().is_some_and(|f| f.of == tip))
            });
            if let Some(next) = &header {
                tip.clone_from(&next.id);
            }
        }

        writers
    }

    /// Whether a read-only review of pull request `number` ran or runs at commit `head`, in
    /// this window or another: one under way or completed, held by a pipeline still, or
    /// completed and since cleared or pruned ([`store::reviewed_head_in`]). One that failed or
    /// was stopped reviewed nothing.
    pub(crate) fn reviewed_at_head(&self, number: u64, head: &str) -> bool {
        self.refresh_pipelines();
        self.with_pipelines(|list| {
            list.iter().any(|p| {
                p.is_review()
                    && p.number == number
                    && p.head_oid.as_deref() == Some(head)
                    && (p.status.is_active() || p.status == PipelineStatus::Completed)
            })
        }) || store::reviewed_head_in(&self.repo.pipelines_file(), number, head)
    }

    /// Returns one pipeline by its root thread id.
    pub(crate) fn pipeline(&self, id: &str) -> Option<PipelineRun> {
        lock(&self.pipelines).get(id).cloned()
    }

    /// Returns pipeline `id` from memory, falling back to `pipelines.json` on disk so another
    /// window's pipeline still gets pull-request base checks and untrusted-checkout protection.
    pub(super) fn pipeline_or_on_disk(&self, id: &str) -> Option<PipelineRun> {
        if let Some(p) = self.pipeline(id) {
            return Some(p);
        }

        let file = self.repo.pipelines_file();
        let Stored::Current(stored) = store::load_pipelines_file::<PipelinesFile>(&file) else {
            return None;
        };

        stored.pipelines.into_iter().find(|p| p.id == id)
    }

    /// Whether thread `id` belongs to a Hub/Autopilot pipeline, in this window's memory or on disk
    /// (so another window's pipeline thread keeps merge protection on follow-ups too).
    pub(super) fn is_pipeline(&self, id: &str) -> bool {
        lock(&self.pipelines).contains_key(id)
            || self
                .with_runs_on_disk(|owners| owners.is_some_and(|owners| owners.contains_key(id)))
                .unwrap_or(false)
    }

    /// Whether `run_id` is the stage `thread_id`'s running pipeline is on: not an engineer's
    /// own turn in the thread of a pipeline that is done or waits for them.
    pub(super) fn is_running_stage(&self, thread_id: &str, run_id: &str) -> bool {
        let map = lock(&self.pipelines);
        map.get(thread_id).is_some_and(|pipeline| {
            pipeline.status == PipelineStatus::Running && pipeline.is_on_run(run_id)
        })
    }

    /// Whether `run_id` is an active `Implement` stage of `thread_id`, or a follow-up turn on a
    /// `NeedsDecision` pipeline, so speculative edits can be reverted if the reply escalates with
    /// `needsDecision: true`.
    pub(super) fn may_escalate_decision(&self, thread_id: &str, run_id: &str) -> bool {
        lock(&self.pipelines)
            .get(thread_id)
            .is_some_and(|pipeline| implements(pipeline, run_id, true))
    }

    /// Transitions a `NeedsDecision` pipeline out of attention when the engineer applies,
    /// opens a PR from, or discards its thread.
    pub(super) fn resolve_decision_status(&self, thread_id: &str, next: PipelineStatus) {
        let mut map = lock(&self.pipelines);
        if let Some(pipeline) = map.get_mut(thread_id)
            && pipeline.status == PipelineStatus::NeedsDecision
        {
            pipeline.status = next;
            pipeline.decision = None;
            // The engineer took the work as it is: what waited for the answer never runs.
            for stage in &mut pipeline.stages {
                if stage.status == StageStatus::Pending {
                    stage.status = StageStatus::Skipped;
                }
            }

            self.persist_pipelines(&mut map);
            drop(map);
            self.pipeline_changed();
        }
    }

    /// Run ids owned by any pipeline, this window's and those the file holds, which another
    /// window may have started since this one read it (so `delete_runs_without_notes` keeps
    /// their logs, a stage under way there included). With a file that is there and cannot be
    /// read, or is a newer Postil's, any run that carries no notes may be one of its pipelines',
    /// so each such run counts ([`runs_without_notes`]).
    pub(super) fn pipeline_run_ids(&self) -> HashSet<String> {
        let mut ids = HashSet::new();
        {
            let guard = lock(&self.pipelines);
            for p in guard.values() {
                ids.extend(p.run_ids().map(str::to_owned));
            }
        }

        // Each pipeline's own id is among its runs.
        let known = self
            .with_runs_on_disk(|owners| {
                owners
                    .map(|owners| ids.extend(owners.keys().cloned()))
                    .is_some()
            })
            .unwrap_or(true);
        if !known {
            ids.extend(runs_without_notes(&self.repo.runs_dir()));
        }

        ids
    }

    /// Saves `map` to the pipelines file; whether it was saved. A save that fails is kept as
    /// [`Runner::pipelines_not_saved`], which the Hub says, so a caller need not look.
    pub(super) fn persist_pipelines(&self, map: &mut HashMap<String, PipelineRun>) -> bool {
        let now = now_secs();
        // Another process's pipelines get their times from it.
        for pipeline in map
            .values_mut()
            .filter(|p| p.owner_pid == Some(std::process::id()))
        {
            pipeline.stamp_stages(now);
        }

        let file = self.repo.pipelines_file();
        let mut stamp = lock(&self.pipelines_stamp);
        let saved = save_pipelines_stamped(&file, map, &mut stamp);
        self.note_pipelines_save(&file, saved);

        saved
    }

    /// Keeps whether the latest save of the pipelines to `file` succeeded.
    fn note_pipelines_save(&self, file: &Path, saved: bool) {
        *lock(&self.pipelines_unsaved) = (!saved).then(|| {
            let why = if files::is_newer_version(file, PIPELINES_VERSION) {
                "a newer version of Postil wrote it, and this one does not replace it"
            } else {
                "it could not be written"
            };

            format!(
                "The pipelines of {} are not being saved to {}: {why}. What changes in them is \
                 lost when Postil closes.",
                self.repo.name(),
                file.display()
            )
        });
    }

    /// Why the pipelines here are not being saved, when the latest save failed: what changed
    /// since is only in memory.
    pub(crate) fn pipelines_not_saved(&self) -> Option<String> {
        lock(&self.pipelines_unsaved).clone()
    }

    fn save_pipelines_dropping_ids(
        &self,
        file: &Path,
        map: &mut HashMap<String, PipelineRun>,
        dropped: &[&str],
        locked: bool,
    ) -> bool {
        let mut stamp = lock(&self.pipelines_stamp);
        let saved = save_pipelines_dropping_stamped(file, map, dropped, &mut stamp, locked);
        self.note_pipelines_save(file, saved);

        saved
    }

    /// Calls `read` with the run ids of the pipelines file, each with its pipeline's id
    /// ([`runs_in`]): read again only once the file changed, and only for its run ids, with no
    /// other window's owner lock looked at. `read` gets `None` for a file that could not be
    /// read; the result is `None` when there is no file.
    fn with_runs_on_disk<T>(
        &self,
        read: impl FnOnce(Option<&HashMap<String, String>>) -> T,
    ) -> Option<T> {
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

        Some(read(on_disk.owners.as_ref()))
    }

    /// Compact summary projection of the best (active, else newest) pipeline per `(WorkKind, u64)`
    /// without cloning full `PipelineRun` bodies, plans, or diffs.
    /// Each marked with what a run of its thread waits on the engineer for, if it does
    /// ([`Runner::waiting_by_thread`]).
    pub(crate) fn best_hub_pipelines(&self) -> HashMap<(WorkKind, u64), crate::hub::PipelineBrief> {
        let mut best = {
            let guard = lock(&self.pipelines);
            crate::hub::index_best_pipeline_briefs(guard.values())
        };

        // Read with the pipelines' lock let go: the slots' is never taken under it here.
        let waiting = self.waiting_by_thread();
        if !waiting.is_empty() {
            for brief in best.values_mut() {
                brief.wait_from(&waiting);
            }
        }

        best
    }

    /// The request each thread's live run waits on the engineer for, by thread id: only the
    /// threads with one.
    pub(crate) fn waiting_by_thread(&self) -> HashMap<String, crate::hub::HubPipelineWaiting> {
        self.slots()
            .by_thread
            .iter()
            .filter_map(|(thread, slot)| {
                let state = slot.run.as_ref()?.state();
                let open = state.open_request()?;
                let waiting = crate::hub::HubPipelineWaiting {
                    run_id: state.header.id.clone(),
                    kind: open.kind,
                    title: open.title,
                    agent: state.header.agent.clone(),
                    started_at: state.started_at(),
                };

                Some((thread.clone(), waiting))
            })
            .collect()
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
        self.with_runs_on_disk(|owners| owners?.get(run_id).cloned())?
    }

    /// What a fresh agent that follows up on `thread` is told of `pipeline`, whose thread it
    /// is, in place of the one stage run the follow-up names (`stage_run`, the first run of
    /// the follow-up's own thread): the implementer's standing rules, the task and approved
    /// plan as the reviewers read them, what the implementer answered, what a later stage that
    /// may write answered (the judge that fixes), the reviewers' findings and what was ruled
    /// on each, what `stage_run` answered when it is a stage that only read, and the files
    /// that differ between the thread's fork and its tip. A follow-up's own thread holds one
    /// stage's run and no other ([`Runner::thread`] walks follow-ups only), and that run may
    /// be a reviewer's, told to change nothing. `None` when the pipeline only reads. Reads the
    /// stages' run logs, and asks git for the changed paths: never called under the slots'
    /// lock.
    pub(super) fn pipeline_so_far(
        &self,
        pipeline: &PipelineRun,
        thread: &Thread,
        stage_run: &str,
    ) -> Option<String> {
        /// The most changed paths that are listed.
        const MAX_PATHS: usize = 60;

        if pipeline.stage_work() != WorkKind::Issue {
            return None;
        }

        // The task below tells the plan only once the pipeline implemented it.
        let plan = if pipeline.implement_run_id.is_some() {
            pipeline.plan_standing()
        } else {
            PlanStanding::NoPlan
        };
        let mut text = format!(
            "{}\nThe task:\n\n{}\n",
            lane::follow_up_rules(pipeline.resolve_conflicts, plan),
            pipeline.review_task()
        );

        let implement = pipeline
            .stages
            .iter()
            .position(|stage| stage.kind == StageKind::Implement);
        // The last stage after the implementer that could change files and ran to its end.
        let fixer = implement.and_then(|at| {
            pipeline.stages[at + 1..]
                .iter()
                .rev()
                .find(|stage| !stage.read_only && stage.status == StageStatus::Completed)
        });

        let label = |stage: &PipelineStageRecord| review::one_line(&stage.label);

        if let Some(at) = implement {
            self.write_stage_reply(&mut text, &pipeline.stages[at], "The implementer");
        }

        if let Some(stage) = fixer {
            let who = format!("A later stage that could change files, {},", label(stage));
            self.write_stage_reply(&mut text, stage, &who);
        }

        write_findings(&mut text, &pipeline.findings);

        // The stage the follow-up names, when it only read: a reviewer's or a planner's own
        // words, which the engineer who follows it up has in mind.
        if let Some(stage) = pipeline
            .stages
            .iter()
            .find(|stage| stage.read_only && stage.run_id.as_deref() == Some(stage_run))
        {
            let who = format!(
                "The stage this follow-up names, {}, which only read and was told to change \
                 nothing,",
                label(stage)
            );
            self.write_stage_reply(&mut text, stage, &who);
        }

        if let Ok(changed) = self.repo.changed_paths(&thread.fork, &thread.tip)
            && !changed.is_empty()
        {
            let mut paths = String::new();
            for each in changed.iter().take(MAX_PATHS) {
                let letter = match each.change {
                    crate::repo::Change::Added => 'A',
                    crate::repo::Change::Deleted => 'D',
                    crate::repo::Change::Modified => 'M',
                    crate::repo::Change::TypeChanged => 'T',
                };
                writeln!(paths, "{letter} {}", each.path).expect("writing to String cannot fail");
            }

            if changed.len() > MAX_PATHS {
                writeln!(paths, "... and {} more", changed.len() - MAX_PATHS)
                    .expect("writing to String cannot fail");
            }

            let fence = standards::fence_for(&paths);
            write!(
                text,
                "\nFiles the thread's branch changed since it started ({}), A added, D deleted, \
                 M modified, T changed type:\n\n{fence}text\n{paths}{fence}\n",
                changed.len()
            )
            .expect("writing to String cannot fail");
        }

        Some(text)
    }

    /// `text`, the engineer's words to run `named` of `pipeline`, as the agent that goes on from
    /// run `of` gets them. When that is another run ([`Runner::turn_to_follow`]), what `named`
    /// answered comes after them: the agent would not know what they are about.
    pub(super) fn words_about(
        &self,
        text: &str,
        (named, of): (&str, &str),
        pipeline: Option<&PipelineRun>,
    ) -> String {
        if named == of {
            return text.to_owned();
        }

        let label = pipeline
            .and_then(|pipeline| {
                let mut stages = pipeline.stages.iter();
                stages.find(|stage| stage.run_id.as_deref() == Some(named))
            })
            .map_or_else(
                || "an earlier run of this thread".to_owned(),
                |stage| review::one_line(&stage.label),
            );
        let mut words = format!("{text}\n");
        let who = format!("The engineer wrote this as they read what {label}");
        self.write_run_reply(&mut words, named, &who);

        words.trim_end().to_owned()
    }

    /// Writes what `stage` answered under `who`, when it ran ([`Runner::write_run_reply`]).
    fn write_stage_reply(&self, text: &mut String, stage: &PipelineStageRecord, who: &str) {
        if let Some(run_id) = stage.run_id.as_deref() {
            self.write_run_reply(text, run_id, who);
        }
    }

    /// Writes what run `run_id` answered under `who`, when it said anything: an agent's text,
    /// quoted as a plan is, in a fence it cannot close.
    fn write_run_reply(&self, text: &mut String, run_id: &str, who: &str) {
        /// The most of one run's reply that is quoted, in bytes: the files hold the work.
        const MAX_REPLY_BYTES: usize = 6 * 1024;

        let Ok(run) = self.run_by_id(run_id) else {
            return;
        };
        let reply = run.state().reply();
        let reply = reply.trim();
        if reply.is_empty() {
            return;
        }

        let (quoted, cut) = head_and_tail(reply, MAX_REPLY_BYTES);
        let fence = standards::fence_for(&quoted);
        write!(
            text,
            "\n{who} ({}, {run_id}) answered:\n\n{fence}text\n{quoted}\n{fence}\n",
            review::one_line(&run.state().header.agent)
        )
        .expect("writing to String cannot fail");
        if cut > 0 {
            writeln!(
                text,
                "({cut} of its {} bytes are cut from the middle, where the line of dots is: \
                 the files hold the work)",
                reply.len()
            )
            .expect("writing to String cannot fail");
        }
    }

    /// Concise git commit subject for a pipeline stage run (e.g. `Issue #42 — Implement`),
    /// avoiding dumping multi-KB agent prompts into git history.
    pub(super) fn pipeline_commit_label(&self, run_id: &str) -> Option<String> {
        let guard = lock(&self.pipelines);
        guard.values().find_map(|p| {
            let stage = p
                .stages
                .iter()
                .find(|stage| stage.run_id.as_deref() == Some(run_id))?;
            let kind = match p.kind {
                WorkKind::Issue => "Issue",
                WorkKind::PullRequest => "PR",
            };

            Some(format!(
                "{kind} #{} — {} ({})",
                p.number,
                stage.label,
                p.title.trim()
            ))
        })
    }

    /// Whether any pipeline this process runs is currently running (including inter-stage
    /// transitions), or completed with Autopilot's step for it under way: between the save of
    /// its end and the start of its pull request work, nothing else says the project is busy.
    /// One another Postil process runs, loaded as running ([`load_pipelines`]), keeps nothing
    /// busy here.
    pub(super) fn has_running_pipeline(&self) -> bool {
        lock(&self.pipelines)
            .values()
            .any(|p| (p.status == PipelineStatus::Running || p.step_under_way()) && runs_here(p))
    }

    /// Whether a pipeline this process runs is running in thread `thread`, whose id it has: its
    /// next stage starts on the reader thread of the one that ended, with no request.
    pub(super) fn runs_pipeline_in(&self, thread: &str) -> bool {
        lock(&self.pipelines)
            .get(thread)
            .is_some_and(|p| p.status == PipelineStatus::Running && runs_here(p))
    }

    /// Whether any pipeline this process runs is under way: running, or waiting at its Plan
    /// Gate. A project with one is kept open: closed, its gate could not be answered from this
    /// process, would no longer own its issue or pull request here, and would no longer hold
    /// back Autopilot's next plan for that repository. So is one with Autopilot's step of a
    /// completed pipeline under way, which the closed project could not finish.
    pub(crate) fn has_active_pipeline(&self) -> bool {
        lock(&self.pipelines)
            .values()
            .any(|p| (p.status.is_active() || p.step_under_way()) && runs_here(p))
    }

    /// Tells the page a pipeline changed: its runs and pipelines are read again, and so is the
    /// Hub, which shows each item's pipeline. Called with the pipelines let go, and only for a
    /// pipeline's own change: a run's part is no change of the Hub's
    /// ([`super::Signals::hub`]).
    pub(super) fn pipeline_changed(&self) {
        self.close_settled_waits();
        (self.notify)();
        (self.hub_notify)();
    }

    /// Run `run` of thread `thread_id` asks the engineer request `number`, which nobody
    /// answered for them. The Hub says so of a pipeline's thread
    /// ([`Runner::best_hub_pipelines`]), whichever repository is open, and the request callback
    /// is told, which notifies the engineer; it is told again once the request is closed
    /// ([`Runner::request_closed`]). A pipeline's stage that is still waiting for it after
    /// [`ANSWER_WAIT`] is stopped ([`Runner::time_out_request`]): nobody may be watching a
    /// pipeline, Autopilot's least of all. A run of the engineer's own, which they started and
    /// watch, and their own turn in a pipeline's thread, wait for as long as it takes.
    pub(super) fn request_opened(self: &Arc<Self>, thread_id: &str, run: &Arc<Run>, number: usize) {
        let (run_id, request) = {
            let state = run.state();
            let Some(request) = state.open_request_numbered(number) else {
                return;
            };
            (state.header.id.clone(), request)
        };

        let item = lock(&self.pipelines).get(thread_id).map(PipelineRun::item);

        // The stage's timer waits on this channel: closing the request drops its sender
        // ([`Runner::request_closed`]), which wakes the timer at once to end, so no thread
        // sleeps out the wait of a request answered long before.
        let (wake, woken) = if self.is_running_stage(thread_id, &run_id) {
            let (wake, woken) = mpsc::channel();
            (Some(wake), Some(woken))
        } else {
            (None, None)
        };

        let key = (run_id.clone(), number);
        lock(&self.asked).insert(
            key.clone(),
            Asked {
                request: request.clone(),
                item,
                _wake: wake,
            },
        );

        // Answered or withdrawn before it was kept, its closing found nothing to tell of.
        if run.state().open_request_numbered(number).is_none() {
            lock(&self.asked).remove(&key);

            return;
        }

        if item.is_some() {
            (self.hub_notify)();
        }

        let mut told = RunRequest {
            run_id: run_id.clone(),
            request,
            item,
            state: RequestState::Asked,
        };
        self.tell_request(&told);

        // Closed while it was told of, its closing may have come before what it was told
        // made (its Activity entry): it is told again, now that it is there.
        if !lock(&self.asked).contains_key(&key) {
            told.state = RequestState::Closed;
            self.tell_request(&told);

            return;
        }

        let Some(woken) = woken else {
            return;
        };

        let wait = *lock(&self.answer_wait);
        let runner = Arc::downgrade(self);
        let thread = thread_id.to_owned();
        #[cfg(test)]
        let counted = TimerCount::new(&self.answer_timers);
        let timer = std::thread::Builder::new()
            .name("answer-wait".to_owned())
            .spawn(move || {
                #[cfg(test)]
                let _counted = counted;

                // Closed, or the runner gone, the sender is dropped: nothing more to do.
                if woken.recv_timeout(wait) != Err(mpsc::RecvTimeoutError::Timeout) {
                    return;
                }

                let stopped = runner
                    .upgrade()
                    .is_some_and(|runner| runner.time_out_request(&thread, &run_id, number, wait));
                if !stopped {
                    return;
                }

                force_stop(&runner, &run_id);
            });
        // No thread: the stage waits for as long as it takes, as before.
        drop(timer);
    }

    /// Stops the stage of thread `thread_id`'s pipeline that run `run_id` is, when its request
    /// `number` is still open after `waited` and the pipeline is still on that stage: the
    /// stage fails saying nobody answered, which frees its Autopilot slot and Retry runs it
    /// again, and the run is stopped as a Stop does, which answers its open requests
    /// "cancelled" and frees its place among the repository's agents. The request callback
    /// is told. Nothing when it was answered, withdrawn or stopped meanwhile. Returns whether
    /// the stage was stopped.
    pub(super) fn time_out_request(
        self: &Arc<Self>,
        thread_id: &str,
        run_id: &str,
        number: usize,
        waited: Duration,
    ) -> bool {
        let Some(request) = self.slots().live_slot(run_id).and_then(|slot| {
            let state = slot.run.as_ref()?.state();
            state.open_request_numbered(number)
        }) else {
            return false;
        };
        let item = lock(&self.pipelines).get(thread_id).map(PipelineRun::item);
        if !self.stop_stage(thread_id, run_id, unanswered(&request, waited)) {
            return false;
        }

        self.tell_request(&RunRequest {
            run_id: run_id.to_owned(),
            request,
            item,
            state: RequestState::Unanswered(waited),
        });

        true
    }

    /// Run `run` of thread `thread_id` ran `call` without its agent asking, where a gate of
    /// Postil's would have refused it (`Entry::Unasked`): the request callback is told, which
    /// raises an unread Activity entry for a pipeline's item and notifies the engineer, as for
    /// a request left to them ([`Self::request_opened`]), in every run: nobody may be watching
    /// it, and the call has run.
    pub(super) fn ran_unasked(&self, thread_id: &str, run: &Run, call: &str) {
        let run_id = run.state().header.id.clone();
        let item = lock(&self.pipelines).get(thread_id).map(PipelineRun::item);
        self.tell_request(&RunRequest {
            run_id,
            request: OpenRequest {
                number: 0,
                kind: RequestKind::Permission,
                title: call.to_owned(),
            },
            item,
            state: RequestState::Unasked,
        });
    }

    /// Tells the request callback of `request`, if one is wired.
    pub(super) fn tell_request(&self, request: &RunRequest) {
        let told = lock(&self.request_callback).clone();
        if let Some(tell) = told {
            tell(self.repo.root(), request);
        }
    }

    /// Request `number` of run `run_id` of thread `thread_id` was answered or withdrawn, or
    /// all of that run's (`None`) closed with its turn or a Stop (closing the project closes
    /// them all, [`Runner::close_all_requests`]): each the request callback was told of as
    /// asked is told of as closed, which marks its Activity entry read, its stage's timer
    /// ends, and the Hub no longer says that its pipeline waits, if it was one's.
    pub(super) fn request_closed(&self, thread_id: &str, run_id: &str, number: Option<usize>) {
        let closed: Vec<((String, usize), Asked)> = {
            let mut asked = lock(&self.asked);
            let keys: Vec<(String, usize)> = asked
                .keys()
                .filter(|(run, asked)| run == run_id && number.is_none_or(|n| n == *asked))
                .cloned()
                .collect();
            keys.into_iter()
                .filter_map(|key| asked.remove_entry(&key))
                .collect()
        };
        if closed.is_empty() {
            return;
        }

        if lock(&self.pipelines).contains_key(thread_id) {
            (self.hub_notify)();
        }

        self.tell_closed(closed);
    }

    /// Every request the request callback was told of as asked and not yet as closed is
    /// told of as closed: the project or app closes, which ends their runs without a turn's
    /// end or a Stop ([`Runner::close`]).
    pub(super) fn close_all_requests(&self) {
        let closed: Vec<((String, usize), Asked)> = lock(&self.asked).drain().collect();
        self.tell_closed(closed);
    }

    /// Tells the request callback that each of `closed` is closed.
    fn tell_closed(&self, closed: Vec<((String, usize), Asked)>) {
        for ((run_id, _), asked) in closed {
            self.tell_request(&RunRequest {
                run_id,
                request: asked.request,
                item: asked.item,
                state: RequestState::Closed,
            });
        }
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
            self.persist_pipelines(&mut map);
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
        if pipeline.status != PipelineStatus::Running || !pipeline.is_on_run(run_id) {
            return;
        }

        pipeline.fail_at(pipeline.current_stage, error);
        self.persist_pipelines(&mut map);
        drop(map);

        // The Hub alone: the caller tells of the run that failed, and with it of its pipeline.
        (self.hub_notify)();
        self.tell_where_it_stopped(thread_id);
    }

    /// Keeps the effort run `run_id` has in effect with its stage of pipeline `thread_id`, for
    /// the page to show beside the stage's model. Nothing for a run that is no stage's, or an
    /// agent that reports no effort. Called once the run began, outside the slots' lock.
    pub(super) fn stage_effort(&self, thread_id: &str, run_id: &str, ran: EffortRan) {
        if ran.is_empty() {
            return;
        }

        let mut map = lock(&self.pipelines);
        let stage = map.get_mut(thread_id).and_then(|pipeline| {
            pipeline
                .stages
                .iter_mut()
                .find(|stage| stage.run_id.as_deref() == Some(run_id))
        });
        if let Some(stage) = stage {
            stage.effort_ran = ran;
            self.persist_pipelines(&mut map);
            drop(map);

            // The Hub alone: the caller tells of the run.
            (self.hub_notify)();
        }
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
            self.persist_pipelines(&mut map);
            drop(map);

            // A read between the launch's save and this one saw a stage running.
            self.pipeline_changed();
        }
    }

    /// Fails stage `stage`, which `advance_pipeline` moved the pipeline to and which could
    /// not start, with `why`. Not once the pipeline moved on meanwhile: a pipeline stopped
    /// while its next stage was launching stays stopped. Returns whether it failed the stage.
    fn fail_unstarted_stage(&self, thread_id: &str, stage: usize, why: String) -> bool {
        let mut map = lock(&self.pipelines);
        let Some(pipeline) = map
            .get_mut(thread_id)
            .filter(|pipeline| awaits_launch(pipeline, stage))
        else {
            return false;
        };
        pipeline.fail_at(stage, why);
        self.persist_pipelines(&mut map);

        true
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
                .find(|p| p.item() == key && p.status.is_active())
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

    /// What was said on `issue`, for an agent that works on it; `None` without `gh`.
    pub(crate) fn issue_talk(&self, issue: AskedIssue) -> Option<IssueTalk> {
        let search_path = self.agents.wait();
        let gh = agents::find_program("gh", &search_path)?;

        Some(github::issue_talk::issue_talk(
            &gh,
            self.repo.root(),
            &search_path,
            issue,
        ))
    }

    /// What the work `request` starts is told was said on its issue; a pull request has its own.
    fn talk_on(&self, request: &StartPipelineRequest) -> Option<IssueTalk> {
        if request.kind != WorkKind::Issue {
            return None;
        }

        let has_plan = request.approved_plan.is_some();

        self.issue_talk(AskedIssue {
            number: request.number,
            without: has_plan.then(|| POSTED_PLAN.to_owned()),
        })
    }

    /// What was said by now on the issue of `pipeline`, for the stages the engineer has it go on
    /// with, `None` when it cannot be read, and what was read before stands. Only a stage that
    /// `plans` is given the plans posted there. Asks GitHub, so under no lock, and what the file
    /// holds of the pipeline is read after it: another window may move it on meanwhile.
    fn talk_now(&self, pipeline: Option<&PipelineRun>, plans: bool) -> Option<IssueTalk> {
        let pipeline = pipeline.filter(|known| known.kind == WorkKind::Issue)?;

        self.issue_talk(AskedIssue {
            number: pipeline.number,
            without: (!plans).then(|| POSTED_PLAN.to_owned()),
        })
        .filter(|talk| !talk.is_unread())
    }

    /// Pipeline `id` as this window has it, or else as the file does.
    fn known_pipeline(&self, id: &str) -> Option<PipelineRun> {
        self.pipeline(id)
            .or_else(|| self.load_pipeline_from_file(id).map(|(theirs, ..)| theirs))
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
        let resolve_conflicts = writable_pr && request.resolve_conflicts;

        // Who wrote the pull request matters only to the agents Postil picks for its review.
        let authors = if request.kind == WorkKind::PullRequest
            && !writable_pr
            && request.stage_overrides.is_empty()
        {
            self.pr_authors(request.number, &request.url)
        } else {
            Vec::new()
        };
        let resolved = stages_to_start(settings, &request, writable_pr, &authors, &self.agents)?;

        // Checked before `gh` is asked for the PR's diff: a request that cannot start is
        // refused as such, whether or not `gh` is there.
        let head_branch = request.head_branch.as_deref().unwrap_or_default();
        if writable_pr && head_branch.trim().is_empty() {
            return Err(Error::BadRequest(format!(
                "PR #{} is missing a head branch name; sync Hub before launching writable Fix & Ready mode",
                request.number
            )));
        }

        // Fetch PR diff and resolve the PR's head commit when reviewing a PR so the read-only
        // worktree checks out the PR's actual code rather than the engineer's local HEAD.
        let (pr_diff, head_oid, fork, conflict_base_oid) = if request.kind == WorkKind::PullRequest
        {
            let target =
                self.pull_request_to_start_on(&mut request, writable_pr, resolve_conflicts)?;
            (
                Some(target.diff),
                target.head_oid,
                target.fork,
                target.conflict_base_oid,
            )
        } else {
            let search_path = self.agents.wait();
            let fork = self
                .repo
                .newest_base(&search_path)?
                .ok_or(Error::NoCommit)?;
            (None, request.head_oid.take(), fork, None)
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
        let memories = self.memories_to_start_with(&mut request, use_memory);

        let talk = self.talk_on(&request);
        let plan_read_to = talk.as_ref().map(IssueTalk::read_to);
        let draft = PipelineRun {
            plan_read_to,
            talk,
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
            diff_left_out: pr_diff.as_deref().and_then(lane::LeftOut::of),
            pr_diff,
            human_gate: request
                .human_gate
                .unwrap_or(settings.lanes().hard_human_gate),
            use_memory,
            status: PipelineStatus::Running,
            current_stage: 0,
            stages: initial_stage_records(&resolved),
            plan: request.approved_plan,
            plan_edited: false,
            plan_by_engineer: false,
            plan_reply: None,
            plan_judge: None,
            accepted_proposals: Vec::new(),
            extra_instructions: request.extra_instructions,
            ci_context,
            revision_feedback: None,
            revised_plan: None,
            evaluation: request.evaluation,
            issue_words: request.issue_words,
            findings: Vec::new(),
            memories,
            implement_run_id: None,
            history_run_ids: Vec::new(),
            earlier_tries: Vec::new(),
            decision: None,
            pr_review_submitted: None,
            writable_pr,
            resolve_conflicts,
            conflict_base_oid,
            owner_pid: Some(self.claim_owner()?),
            created_at: now_secs(),
            pull_text: None,
            autopilot: request.autopilot,
            autopilot_end: None,
            own_check: None,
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
        resolve_conflicts: bool,
    ) -> Result<PrStartTarget> {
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

        let conflict_base_oid = if resolve_conflicts {
            let base = request
                .base_branch
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Error::BadRequest(format!(
                        "PR #{number} is missing a base branch name; sync Hub before resolving \
                         merge conflicts"
                    ))
                })?;
            let fetched_base = match remote.as_deref() {
                Some(r) => self.repo.fetch_pr_base(r, number, base, &search_path)?,
                None => self.repo.local_branch_commit(base)?.ok_or_else(|| {
                    Error::BadRequest(format!(
                        "could not resolve base branch {base:?} for PR #{number} conflict \
                         resolution"
                    ))
                })?,
            };
            Some(fetched_base)
        } else {
            None
        };

        Ok(PrStartTarget {
            diff: Arc::from(diff),
            head_oid: resolved_pr_head.or(asked_head),
            fork,
            conflict_base_oid,
        })
    }

    /// The team memories a new pipeline carries: those `request` names, taken from it, else
    /// what a recall for its title and labels finds once team memory is ready.
    fn memories_to_start_with(
        &self,
        request: &mut StartPipelineRequest,
        use_memory: bool,
    ) -> Vec<HubMemoryHit> {
        if !use_memory {
            return Vec::new();
        }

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
        let mode = if draft.is_review() {
            Mode::Read
        } else {
            Mode::Work
        };
        let item = match draft.kind {
            WorkKind::Issue => "issue",
            WorkKind::PullRequest => "pr",
        };
        let place = Place::New {
            fork,
            title: format!("{item}-{} {}", draft.number, draft.title),
            mode,
        };
        let new = stage_run(&draft, 0, team_memory, place);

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

            draft.stamp_stages(now_secs());

            // Saved here, under `runs/active.lock`, before the run's log is made: another
            // window's sweep of logs without notes (`pipeline_run_ids`) then never finds the
            // log before the file names it, at the cost of a run start in another window
            // waiting out this save.
            {
                let mut map = lock(&self.pipelines);
                map.insert(root_id, draft.clone());
                self.persist_pipelines(&mut map);
            }

            Ok(Content::text(first_prompt))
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
        let guard = files::lock(&pipelines_lock_file(&file)).ok();
        self.save_pipelines_dropping_ids(&file, &mut map, &[id], guard.is_some());
        drop(guard);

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
        drop(thread::update(&self.repo, &pipeline.id, |stored| {
            // Record the PR's real base branch (not whichever branch the main worktree
            // happened to have checked out) so `push_pull_request` never refuses a push
            // when the engineer has their own PR branch checked out locally.
            if pipeline.base_branch.is_some() {
                stored.base.clone_from(&pipeline.base_branch);
            }
            stored.pull_request = Some(thread::PullRequest {
                url: pipeline.url.clone(),
                state: PullState::Open,
                is_draft,
                // What the Hub held as the pipeline started, which any later read may correct.
                is_draft_at: None,
                last_pushed: pipeline.head_oid.clone(),
                last_pushed_at: Some(crate::usage::now_secs()),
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
        let talk = self.talk_now(self.known_pipeline(&request.pipeline).as_ref(), false);
        let refreshed = self.load_pipeline_from_file(&request.pipeline);
        let (prior, next_index) = {
            let mut map = lock(&self.pipelines);
            let pipeline = self.take_up(&mut map, &request.pipeline, AT_GATE, refreshed)?;
            let prior = self.claim(pipeline)?;
            pipeline.hear(talk, false);

            pipeline.accepted_proposals = request.accepted_proposals;
            pipeline.extra_instructions = request.extra_instructions;
            pipeline.revised_plan = None;

            // Saturating: `current_stage` comes from a file, which may hold anything.
            let next = pipeline.current_stage.saturating_add(1);
            if next >= pipeline.stages.len() {
                pipeline.status = PipelineStatus::Completed;
                let snapshot = pipeline.clone();

                self.persist_pipelines(&mut map);
                drop(map);
                self.pipeline_changed();

                return Ok(snapshot);
            }

            pipeline.begin_stage(next);
            self.persist_pipelines(&mut map);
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

        let talk = self.talk_now(self.known_pipeline(&request.pipeline).as_ref(), true);
        let refreshed = self.load_pipeline_from_file(&request.pipeline);
        let prior = {
            let mut map = lock(&self.pipelines);
            let pipeline = self.take_up(&mut map, &request.pipeline, AT_GATE, refreshed)?;
            let prior = self.claim(pipeline)?;
            pipeline.hear(talk, true);

            // A plan sent back twice is revised from its latest form, the one this feedback
            // is about. With no plan to keep (none is at a gate without one), the one kept
            // before stays.
            let judge = pipeline.plan_judge.take();
            if let Some(plan) = pipeline.plan.take() {
                pipeline.revised_plan = Some(RevisedPlan {
                    plan,
                    judge,
                    edited: pipeline.plan_edited,
                });
            }

            pipeline.plan_edited = false;
            pipeline.plan_by_engineer = false;
            pipeline.plan_reply = None;
            pipeline.accepted_proposals.clear();
            pipeline.revision_feedback = Some(request.feedback.clone());
            pipeline.findings.clear();
            for index in 0..pipeline.stages.len() {
                pipeline.set_aside_run(index, false);
                let stage = &mut pipeline.stages[index];
                stage.status = StageStatus::Pending;
                stage.error = None;
            }

            pipeline.begin_stage(0);
            self.persist_pipelines(&mut map);
            prior
        };

        self.launch_or_put_back(prior, 0, Some(&request.feedback))
    }

    /// Puts the engineer's own words in place of the plan of a pipeline at its Plan Gate, or of
    /// one that failed or was stopped before its build began. Nothing starts: the plan waits as
    /// it did, for the gate's answer, a retry or [`Runner::skip_plan_judge`].
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] for a plan with a blank summary, [`Error::NoSuchPipeline`] when the
    /// pipeline does not exist, and [`Error::PipelineConflict`] when it is at work or done, its
    /// build began, its thread ended, or its plan is not the one the edit began from.
    pub(crate) fn edit_pipeline_plan(&self, request: EditPlanRequest) -> Result<PipelineRun> {
        if request.plan.summary.trim().is_empty() {
            return Err(Error::BadRequest("the plan needs a summary".to_owned()));
        }

        let id = &request.pipeline;
        if let Some(known) = self.known_pipeline(id) {
            self.refuse_if_thread_ended(id, known.item())?;
        }

        let refreshed = self.load_pipeline_from_file(id);
        let mut map = lock(&self.pipelines);
        let pipeline = self.take_up(&mut map, id, AT_REST, refreshed)?;
        if pipeline.build_began() {
            return Err(Error::PipelineConflict(format!(
                "pipeline {id} already began to build its plan: it cannot be changed now"
            )));
        }

        if pipeline.plan.as_ref() != Some(&request.was) {
            return Err(Error::PipelineConflict(format!(
                "the plan of pipeline {id} changed since this edit of it began: copy what you \
                 wrote, cancel, and edit the plan as it is now"
            )));
        }

        // Its owner from here on, or a save would take the file's copy over this one.
        pipeline.owner_pid = Some(self.claim_owner()?);
        if request.plan != request.was {
            pipeline.plan_edited = true;
            pipeline.plan_by_engineer = true;
        }
        pipeline.plan = Some(request.plan);
        let edited = pipeline.clone();

        self.persist_pipelines(&mut map);
        drop(map);
        self.pipeline_changed();

        Ok(edited)
    }

    /// Goes on without the judge of a plan, when the pipeline failed or was stopped at it: the
    /// plan waits at the Plan Gate for the engineer, whose word it then has, also where the
    /// pipeline was to pass no gate. The judge's run is kept as an earlier try. The stages after
    /// it go to agents `settings` has turned on, as a retry's do ([`PipelineRun::restaff`]): the
    /// judge's own agent may be off by now, and theirs too.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchPipeline`] when the pipeline does not exist, and
    /// [`Error::PipelineConflict`] when it did not end at its plan's judge or its thread ended;
    /// [`Error::PipelineActive`] when another pipeline is active for the same item; and those of
    /// [`PipelineRun::restaff`].
    pub(crate) fn skip_plan_judge(&self, id: &str, settings: &Settings) -> Result<PipelineRun> {
        if let Some(known) = self.known_pipeline(id) {
            self.refuse_if_thread_ended(id, known.item())?;
            self.refuse_if_active_in_file(known.item(), Some(id))?;
        }

        let search_path = self.agents.wait();
        let installed = |choice: &AgentChoice| agents::is_installed(choice, &search_path);
        let refreshed = self.load_pipeline_from_file(id);
        // In `start_pipeline`'s order, as a retry.
        let starting = lock(&self.starting_pipelines);
        let mut map = lock(&self.pipelines);
        self.take_up(&mut map, id, FAILED_OR_STOPPED, refreshed)?;
        refuse_beside_another(&map, &starting, &map[id])?;
        drop(starting);

        let pipeline = map
            .get_mut(id)
            .expect("taken up above, under the same lock");
        let judge = pipeline.retried_stage();
        if pipeline.stages[judge].kind != StageKind::PlanJudge || pipeline.plan.is_none() {
            return Err(Error::PipelineConflict(format!(
                "pipeline {id} did not end at the judge of its plan: there is none to skip"
            )));
        }

        let staffed = pipeline.restaff(judge + 1, settings, &[], &installed)?;
        pipeline.owner_pid = Some(self.claim_owner()?);
        pipeline.stages = staffed;
        pipeline.set_aside_run(judge, pipeline.status == PipelineStatus::Failed);
        pipeline.current_stage = judge;
        pipeline.stages[judge].status = StageStatus::Skipped;
        pipeline.stages[judge].error = None;
        pipeline.human_gate = true;
        pipeline.status = PipelineStatus::AwaitingGate;
        let waiting = pipeline.clone();

        self.persist_pipelines(&mut map);
        drop(map);
        self.pipeline_changed();

        Ok(waiting)
    }

    /// Retries a `Failed` or `Stopped` pipeline from its failed/current stage without losing
    /// prior completed stages or the thread's worktree. The stages still to run go to agents
    /// `settings` has turned on ([`PipelineRun::restaff`]), and a review posted before counts as
    /// not posted: what it finds now is new, and what it had found is settled
    /// ([`review::Finding::settled`]).
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchPipeline`] when the pipeline does not exist, and
    /// [`Error::PipelineConflict`] when it is not failed or stopped, its thread ended (a
    /// pipeline discarded at its gate), its review is being posted, or another pipeline is
    /// active for the same item; and those of [`PipelineRun::restaff`].
    pub(crate) fn retry_pipeline(
        self: &Arc<Self>,
        pipeline_id: &str,
        settings: &Settings,
    ) -> Result<PipelineRun> {
        let known = self.known_pipeline(pipeline_id);
        let plans = |pipeline: &PipelineRun| pipeline.plans_at(pipeline.retried_stage());
        let talk = self.talk_now(known.as_ref(), known.as_ref().is_some_and(plans));
        let mut authors = Vec::new();
        if let Some(known) = known {
            self.refuse_if_thread_ended(pipeline_id, known.item())?;
            self.refuse_if_active_in_file(known.item(), Some(pipeline_id))?;
            if known.is_review() {
                // The post would mark what this run finds as posted.
                if lock(&self.submitting_reviews).contains(&known.number) {
                    return Err(Error::PipelineConflict(format!(
                        "the review of PR #{} is being posted: wait for it",
                        known.number
                    )));
                }

                authors = self.pr_authors(known.number, &known.url);
            }
        }

        let search_path = self.agents.wait();
        let installed = |choice: &AgentChoice| agents::is_installed(choice, &search_path);
        let refreshed = self.load_pipeline_from_file(pipeline_id);

        let (prior, retry_index) = {
            // In `start_pipeline`'s order, which holds both while it checks the same.
            let starting = lock(&self.starting_pipelines);
            let mut map = lock(&self.pipelines);
            self.take_up(&mut map, pipeline_id, FAILED_OR_STOPPED, refreshed)?;
            // One active pipeline per issue or PR, as `start_pipeline` keeps: one started for
            // it since this one stopped holds it now.
            refuse_beside_another(&map, &starting, &map[pipeline_id])?;
            drop(starting);

            let pipeline = map
                .get_mut(pipeline_id)
                .expect("taken up above, under the same lock");
            let stage_idx = pipeline.retried_stage();
            let staffed = pipeline.restaff(stage_idx, settings, &authors, &installed)?;
            let prior = self.claim(pipeline)?;
            pipeline.stages = staffed;
            let plans = pipeline.plans_at(stage_idx);
            pipeline.hear(talk, plans);
            if pipeline.pr_review_submitted.take().is_some() {
                for finding in &mut pipeline.findings {
                    finding.settled = true;
                }
            }
            pipeline.set_aside_run(stage_idx, prior.status == PipelineStatus::Failed);
            pipeline.begin_stage(stage_idx);
            self.persist_pipelines(&mut map);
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
    /// page last showed, or while another window holds it; [`Error::NoSuchPipeline`] when it is
    /// no longer kept; [`Error::NoGh`] or [`Error::GitHub`] when `gh` is missing or fails. A
    /// review posted but whose pipeline could not be saved as having sent it is no error: it is
    /// on GitHub, and its outcome says so in `not_recorded` ([`Error::ReviewNotRecorded`]'s
    /// message), with the comments left out of it.
    pub(crate) fn submit_pr_review(
        &self,
        request: &SubmitPrReviewRequest,
    ) -> Result<github::PrReviewOutcome> {
        if request.number == 0 {
            return Err(Error::BadRequest("there is no PR #0".to_owned()));
        }

        let _posting = self.reserve_review(request.number)?;

        // The pipeline's head commit and diff place the inline comments: another PR's would
        // pin the review to a commit that is not this PR's, or fold comments wrongly.
        let (commit_id, pr_diff) = match request.pipeline.as_deref() {
            None => (None, None),
            Some(pid) => self.review_to_submit(pid, request)?,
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
            let was_present = map
                .get_mut(pid)
                .map(|pipeline| {
                    pipeline.pr_review_submitted = Some(PrSubmitted {
                        verdict: outcome.effective_verdict.unwrap_or(request.verdict),
                        requested: Some(request.verdict),
                        comments_count: outcome.inline_posted + outcome.folded_into_body,
                        submitted_at: now_secs(),
                    });
                })
                .is_some();

            // Kept only in memory, it would be forgotten at the next start, and the review
            // offered to be sent again. Once marked submitted, an older review past
            // `MAX_FINISHED_PIPELINES` may be legitimately pruned by `persist_pipelines`; in
            // that case `saved == true` and `map.get(pid).is_none()` means it was recorded.
            let saved = self.persist_pipelines(&mut map);
            let kept = was_present
                && map
                    .get(pid)
                    .is_none_or(|pipeline| pipeline.pr_review_submitted.is_some());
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

    /// Posts the engineer's own `review` ([`github::post_own_review`]).
    ///
    /// # Errors
    ///
    /// [`Error::PipelineConflict`] while a review of it is being posted from this window already;
    /// [`Error::NoGh`] and as [`github::post_own_review`].
    pub(crate) fn post_own_review(&self, review: &github::PrReviewSubmission<'_>) -> Result<()> {
        let _posting = self.reserve_review(review.number)?;
        let search_path = self.agents.wait();
        let gh = agents::find_program("gh", &search_path).ok_or(Error::NoGh)?;

        github::post_own_review(&gh, self.repo.root(), &search_path, review)
    }

    /// Keeps any other review of pull request `number` from being posted from this window until
    /// what it returns is dropped.
    fn reserve_review(&self, number: u64) -> Result<SubmitReservation<'_>> {
        if !lock(&self.submitting_reviews).insert(number) {
            return Err(Error::PipelineConflict(format!(
                "a review of PR #{number} is being posted already: wait for it"
            )));
        }

        Ok(SubmitReservation {
            runner: self,
            number,
        })
    }

    /// The head commit and the diff of pipeline `pid`, whose review `request` posts.
    ///
    /// # Errors
    ///
    /// Those of [`Runner::submit_pr_review`] for the pipeline a request names.
    fn review_to_submit(
        &self,
        pid: &str,
        request: &SubmitPrReviewRequest,
    ) -> Result<(Option<String>, Option<Arc<str>>)> {
        // Read outside `self.pipelines` so another window's file lock cannot stall reads.
        let refreshed = self.load_pipeline_from_file(pid);
        let (head_oid, inline_diff) = {
            let mut map = lock(&self.pipelines);
            Self::apply_refreshed_pipeline(&mut map, pid, refreshed);

            // One no longer kept (finished, and pruned past the newest 200) is said to be
            // gone, not to be another PR's review.
            let pipeline = map
                .get(pid)
                .ok_or_else(|| Error::NoSuchPipeline { id: pid.to_owned() })?;
            if pipeline.item() != (WorkKind::PullRequest, request.number) {
                return Err(Error::BadRequest(format!(
                    "pipeline {pid:?} is not a review of PR #{} in this repository",
                    request.number
                )));
            }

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

            (pipeline.head_oid.clone(), pipeline.pr_diff.clone())
        };

        // Read any externalized `.diff` file outside `self.pipelines` so multi-MB disk
        // I/O never stalls other pipeline readers.
        let diff = inline_diff.or_else(|| store::saved_diff(&self.repo.pipelines_file(), pid));

        Ok((head_oid, diff))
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
        self.discard_pipeline_where(id, false)
    }

    /// As [`Runner::discard_pipeline`], for a Plan Gate's Discard that names its repository:
    /// only while the pipeline waits at its gate, as a gate kept in the pipelines file is
    /// discarded only then (`discard_persisted_gate`). A page drawn before the plan was
    /// approved or sent back elsewhere (the Hub's plan sheet, read again only once the Hub
    /// is) must not stop the work that followed.
    ///
    /// # Errors
    ///
    /// As [`Runner::discard_pipeline`], and [`Error::PipelineConflict`] when the pipeline does
    /// not wait at its gate.
    pub(crate) fn discard_pipeline_gate(self: &Arc<Self>, id: &str) -> Result<()> {
        self.discard_pipeline_where(id, true)
    }

    fn discard_pipeline_where(self: &Arc<Self>, id: &str, at_gate: bool) -> Result<()> {
        let refreshed = self.load_pipeline_from_file(id);
        {
            let mut map = lock(&self.pipelines);
            Self::apply_refreshed_pipeline(&mut map, id, refreshed);

            let pipeline = map
                .get(id)
                .ok_or_else(|| Error::NoSuchPipeline { id: id.to_owned() })?;
            self.refuse_if_held_elsewhere(pipeline)?;
            if at_gate && pipeline.status != PipelineStatus::AwaitingGate {
                return Err(Error::PipelineConflict(format!(
                    "pipeline {id} is not awaiting plan approval"
                )));
            }
        }

        self.stop_pipeline(id);

        let (busy_now, live) = self.busy_and_live(id);
        if !busy_now {
            drop(self.end_thread(id, super::Ending::Discard));

            return Ok(());
        }

        if let Some(ref run) = live {
            drop(self.cancel(run));
        }

        let runner = Arc::clone(self);
        let thread = id.to_owned();
        let waited = std::thread::Builder::new()
            .name("pipeline-discard".to_owned())
            .spawn(move || runner.discard_when_idle(&thread, live.as_deref()));
        drop(waited);

        Ok(())
    }

    /// Whether thread `id` is busy in this window, and the id of its live run, if it has one.
    fn busy_and_live(&self, id: &str) -> (bool, Option<String>) {
        let slots = self.slots();
        let Some(slot) = slots.by_thread.get(id) else {
            return (false, None);
        };
        let live = slot.run.as_ref().and_then(|run| {
            let state = run.state();
            state.live().then(|| state.header.id.clone())
        });

        (slot.busy(), live)
    }

    /// Refuses a retry of pipeline `id`, of `key`, once its thread ended: a pipeline discarded
    /// at its gate, or whose thread was discarded or applied since, has no worktree for a stage
    /// to run in, and a new lane is what works on the item again. Ended is for good, so this is
    /// read with no lock held. A thread the record does not hold is left to the launch.
    fn refuse_if_thread_ended(&self, id: &str, key: (WorkKind, u64)) -> Result<()> {
        let Some(thread) = self.thread_record(id) else {
            return Ok(());
        };
        let ended = match thread.state {
            State::Discarded => "discarded",
            State::Applied => "applied",
            State::Open | State::Evicted => return Ok(()),
        };

        let item = match key.0 {
            WorkKind::Issue => "the issue",
            WorkKind::PullRequest => "the pull request",
        };

        Err(Error::PipelineConflict(format!(
            "pipeline {id} cannot be retried: its work was {ended}. Start a new lane for \
             {item} (#{}) to work on it again",
            key.1
        )))
    }

    /// Refuses a start or retry for `key` while the pipelines file holds another active
    /// pipeline for it (`except` is the one retried): one another window started, which this
    /// one's list does not hold until it reopens. Read before this window's own check, so not
    /// under its locks; two windows starting in the same instant can still both pass.
    fn refuse_if_active_in_file(&self, key: (WorkKind, u64), except: Option<&str>) -> Result<()> {
        let on_disk = read_pipelines_summary(&self.repo.pipelines_file());
        match on_disk
            .iter()
            .find(|p| Some(p.id.as_str()) != except && p.item() == key && p.status.is_active())
        {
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
        let Stored::Current(stored) = store::load_pipelines_file::<PipelinesFile>(&file) else {
            return None;
        };
        let mut theirs = stored.pipelines.into_iter().find(|p| p.id == id)?;
        let print = fingerprint(&theirs);
        let interrupted = mark_interrupted(&file, &mut theirs);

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

            if mine.seen == Some(print) && !(interrupted && mine.under_way()) {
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

    /// Pipeline `id` once this window took in what another one did to it since: its answer may
    /// have been given, and its reviews run, there. `None` when there is none.
    pub(super) fn refreshed_pipeline(&self, id: &str) -> Option<PipelineRun> {
        let refreshed = self.load_pipeline_from_file(id);
        let mut map = lock(&self.pipelines);
        Self::apply_refreshed_pipeline(&mut map, id, refreshed);

        map.get(id).cloned()
    }

    /// Pipeline `id` as the window that moved it on last left it. This window's copy stays as it
    /// is, unlike in [`Runner::refreshed_pipeline`]: [`Runner::pipeline_followed_up`] compares it
    /// with the file to tell that a question was answered in another window.
    pub(super) fn latest_pipeline(&self, id: &str) -> Option<PipelineRun> {
        self.load_pipeline_from_file(id)
            .map(|(theirs, ..)| theirs)
            .or_else(|| self.pipeline(id))
    }

    /// The pipeline of thread `id`, if it has one, for a follow-up of the engineer's.
    ///
    /// # Errors
    ///
    /// [`Error::PipelineConflict`] for one under way, which asks for no follow-up: its next stage
    /// starts with no request, and at its Plan Gate nothing is approved yet, so an agent told to
    /// go on with the work would implement a plan the engineer has not answered. Also for one
    /// that waits for a decision in another window, where the answer makes it go on, and for one
    /// whose question, still shown here, was answered in another window.
    pub(super) fn pipeline_followed_up(&self, id: &str) -> Result<Option<PipelineRun>> {
        let waits = |pipeline: &PipelineRun| pipeline.status == PipelineStatus::NeedsDecision;
        let asked = self.pipeline(id).as_ref().is_some_and(waits);
        let Some(pipeline) = self.refreshed_pipeline(id) else {
            return Ok(None);
        };

        pipeline.refuse_follow_up()?;
        if waits(&pipeline) {
            self.refuse_if_held_elsewhere(&pipeline)?;
        } else if asked {
            self.pipeline_changed();

            return Err(Error::PipelineConflict(format!(
                "pipeline {id} no longer waits for a decision: it was answered in another window"
            )));
        }

        Ok(Some(pipeline))
    }

    /// The diff `pipeline`, a PR review, was made on ([`pr_diff_of`]).
    pub(crate) fn pr_diff(&self, pipeline: &PipelineRun) -> Option<Arc<str>> {
        pr_diff_of(&self.repo.pipelines_file(), pipeline)
    }

    /// Whether `pipeline`, not finished, is another live Postil process's to go on with
    /// ([`Runner::refuse_if_held_elsewhere`]).
    pub(crate) fn is_held_elsewhere(&self, pipeline: &PipelineRun) -> bool {
        pipeline.status != PipelineStatus::Completed
            && pipeline.owned_elsewhere(&self.repo.pipelines_file())
    }

    /// [`held_elsewhere`] when another live Postil process owns `pipeline`.
    pub(super) fn refuse_if_held_elsewhere(&self, pipeline: &PipelineRun) -> Result<()> {
        if pipeline.owned_elsewhere(&self.repo.pipelines_file()) {
            return Err(held_elsewhere(&pipeline.id));
        }

        Ok(())
    }

    /// The record of thread `id`; `None` when there is none, or it cannot be read.
    pub(super) fn thread_record(&self, id: &str) -> Option<Thread> {
        thread::find(&self.repo, id).ok().flatten()
    }

    /// Whether `thread` has local commits that have neither been applied nor pushed to its PR.
    pub(super) fn has_unapplied_or_unpushed(t: &Thread) -> bool {
        !t.state.ended()
            && t.tip != t.fork
            && t.pull_request
                .as_ref()
                .is_none_or(|pr| pr.last_pushed.as_deref() != Some(t.tip.as_str()))
    }

    /// Merges any pipelines on disk that another window created or updated into `map` (called
    /// under `pipelines.lock` before deletion checks).
    fn refresh_pipelines_from_disk(file: &Path, map: &mut HashMap<String, PipelineRun>) {
        let Stored::Current(stored) = store::load_pipelines_file::<PipelinesFile>(file) else {
            return;
        };
        let ours = std::process::id();
        for mut theirs in stored.pipelines {
            let print = fingerprint(&theirs);
            theirs.seen = Some(print);
            let interrupted = mark_interrupted(file, &mut theirs);

            let replace = match map.get(&theirs.id) {
                None => true,
                Some(mine) => {
                    mine.owner_pid != Some(ours)
                        && (mine.seen != Some(print)
                            || theirs.owned_elsewhere(file)
                            || (interrupted && mine.under_way()))
                }
            };
            if replace {
                let prev_diff = map.get(&theirs.id).and_then(|mine| mine.pr_diff.clone());
                if theirs.pr_diff.is_none() {
                    theirs.pr_diff = prev_diff;
                }
                map.insert(theirs.id.clone(), theirs);
            }
        }
    }

    /// Refuses to delete `pipeline` while it is active or another live window holds it.
    fn refuse_unless_finished(&self, pipeline: &PipelineRun) -> Result<()> {
        if pipeline.status.is_active() {
            return Err(Error::PipelineConflict(format!(
                "pipeline {} is still active: stop it before deleting",
                pipeline.id
            )));
        }

        self.refuse_if_held_elsewhere(pipeline)
    }

    /// Checks without mutating state whether pipeline `id` (if any) is safe to delete.
    ///
    /// # Errors
    ///
    /// [`Error::PipelineConflict`] if the pipeline is active or held by another live window.
    pub(super) fn check_pipeline_deletable(&self, id: &str) -> Result<()> {
        let mut map = lock(&self.pipelines);
        let file = self.repo.pipelines_file();
        Self::refresh_pipelines_from_disk(&file, &mut map);

        let Some(pipeline) = map.get(id) else {
            return Ok(());
        };

        self.refuse_unless_finished(pipeline)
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
        let guard = files::lock(&pipelines_lock_file(&file)).ok();
        Self::refresh_pipelines_from_disk(&file, &mut map);

        let Some(pipeline) = map.get(id) else {
            return Ok(None);
        };
        self.refuse_unless_finished(pipeline)?;

        let removed = map.remove(id).expect("checked present above");
        let (removed, freed_bytes) = self
            .save_without(&file, &mut map, vec![removed], guard)
            .ok_or_else(|| {
                Error::PipelineConflict(format!(
                    "could not save pipelines.json while deleting {id}"
                ))
            })?;
        let run_ids = removed
            .iter()
            .flat_map(PipelineRun::run_ids)
            .map(str::to_owned)
            .collect();

        Ok(Some((run_ids, freed_bytes)))
    }

    /// Saves `map` without the finished pipelines `removed`, which the caller took out of it
    /// under `guard`, the pipelines file's lock if it was had, and removes their `.diff` files.
    /// Returns them, with the bytes freed; `None`, with them put back in `map`, when it could
    /// not be saved.
    fn save_without(
        &self,
        file: &Path,
        map: &mut HashMap<String, PipelineRun>,
        removed: Vec<PipelineRun>,
        guard: Option<fs::File>,
    ) -> Option<(Vec<PipelineRun>, u64)> {
        let ids: Vec<&str> = removed.iter().map(|p| p.id.as_str()).collect();
        if !self.save_pipelines_dropping_ids(file, map, &ids, guard.is_some()) {
            map.extend(removed.into_iter().map(|p| (p.id.clone(), p)));

            return None;
        }

        remember_reviewed_heads(file, &removed.iter().collect::<Vec<_>>());
        drop(guard);

        let freed_bytes = remove_pipeline_diffs(file, &ids);
        *lock(&self.pipeline_runs_on_disk) = None;

        Some((removed, freed_bytes))
    }

    /// Refreshes this runner's in-memory pipeline map from `pipelines.json` on disk.
    pub(super) fn refresh_pipelines(&self) {
        let mut map = lock(&self.pipelines);
        let file = self.repo.pipelines_file();
        Self::refresh_pipelines_from_disk(&file, &mut map);
    }

    /// Takes the pipelines another window started or moved on since this one last read or wrote
    /// `pipelines.json`, for the page's list. The file is read only when it changed, or when a
    /// window that closed left one under way, which it may not have written.
    pub(crate) fn follow_pipelines(&self) {
        let file = self.repo.pipelines_file();
        let Some(now) = crate::repo::FileStamp::at(&file) else {
            return;
        };
        let is_read = *lock(&self.pipelines_stamp) == Some(now)
            || *lock(&self.pipelines_followed) == Some(now);
        if is_read && !self.holds_abandoned(&file) {
            return;
        }

        // The stamp is of before the read: a write between the two is read the next time.
        self.refresh_pipelines();
        *lock(&self.pipelines_followed) = Some(now);
    }

    /// Whether a pipeline of another window's is under way here though that window is gone.
    fn holds_abandoned(&self, file: &Path) -> bool {
        let ours = Some(std::process::id());

        lock(&self.pipelines).values().any(|pipeline| {
            pipeline.owner_pid != ours && pipeline.under_way() && !pipeline.owned_elsewhere(file)
        })
    }

    /// Lists finished pipelines eligible for bulk `Clear Done` without mutating state yet,
    /// returning `(candidates, kept_unapplied)`.
    ///
    /// Never selects active pipelines, pipelines owned by another live Postil window, unsubmitted
    /// completed PR reviews, or pipelines whose worktree still has unapplied or unpushed commits.
    pub(super) fn done_pipeline_candidates(
        &self,
        threads: &HashMap<String, Thread>,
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
                || pipeline.owned_elsewhere(&file)
            {
                continue;
            }

            let thread = threads.get(&pipeline.id);
            let ended_locally = thread.is_some_and(|t| t.state.ended());

            let needs_attention_status = pipeline.status == PipelineStatus::NeedsDecision
                || (!ended_locally
                    && matches!(
                        pipeline.status,
                        PipelineStatus::Failed | PipelineStatus::Stopped
                    ));

            let has_open_pr = thread.is_some_and(|t| {
                t.pull_request
                    .as_ref()
                    .is_some_and(|pr| pr.state == PullState::Open)
            });
            if pipeline.has_unposted_review() || needs_attention_status || has_open_pr {
                continue;
            }

            if thread.is_some_and(Self::has_unapplied_or_unpushed) {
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
        let guard = files::lock(&pipelines_lock_file(&file)).ok();
        Self::refresh_pipelines_from_disk(&file, &mut map);

        let mut removed: Vec<PipelineRun> = Vec::new();
        for id in ids {
            let Some(pipeline) = map.get(id) else {
                continue;
            };
            if pipeline.status.is_active()
                || pipeline.has_unposted_review()
                || pipeline.status == PipelineStatus::NeedsDecision
                || pipeline.owned_elsewhere(&file)
            {
                continue;
            }

            removed.extend(map.remove(id));
        }

        if removed.is_empty() {
            return (Vec::new(), 0);
        }

        self.save_without(&file, &mut map, removed, guard)
            .map_or_default(|(dropped, freed_bytes)| {
                (dropped.into_iter().map(|p| p.id).collect(), freed_bytes)
            })
    }

    /// The wait [`Runner::discard_pipeline`] runs on its helper thread: polls until thread
    /// `id` is idle, cancelling any live run (including one that finished launching after
    /// `discard_pipeline` returned) and forcing it once [`super::FORCE_AFTER`] has passed, then
    /// discards the thread. Gives up after a minute, leaving the thread for the engineer.
    fn discard_when_idle(&self, id: &str, initial_run: Option<&str>) {
        const POLL: Duration = Duration::from_millis(100);
        const GIVE_UP: Duration = Duration::from_secs(60);

        let started = Instant::now();
        let mut cancelled: Option<(String, Instant)> =
            initial_run.map(|run_id| (run_id.to_owned(), started));
        let mut forced = false;
        while started.elapsed() < GIVE_UP {
            // Abort discard if the engineer retried the pipeline meanwhile.
            if lock(&self.pipelines)
                .get(id)
                .is_some_and(|p| p.status != PipelineStatus::Stopped)
            {
                return;
            }

            let (busy, live) = self.busy_and_live(id);
            if !busy {
                drop(self.end_thread(id, super::Ending::Discard));

                return;
            }

            if let Some(live_id) = live {
                let is_new = cancelled.as_ref().is_none_or(|(prev, _)| prev != &live_id);
                if is_new {
                    drop(self.cancel(&live_id));
                    cancelled = Some((live_id, Instant::now()));
                    forced = false;
                } else if !forced
                    && let Some((_, at)) = &cancelled
                    && at.elapsed() > super::FORCE_AFTER
                {
                    // A second Stop past the wait ends an agent that did not stop when asked.
                    drop(self.cancel(&live_id));
                    forced = true;
                }
            }

            std::thread::sleep(POLL);
        }
    }

    /// Marks any active (`Running` or `AwaitingGate`) or `NeedsDecision` pipeline in thread
    /// `thread_id` as Stopped.
    pub(crate) fn stop_pipeline(&self, thread_id: &str) {
        self.stop_pipeline_if(thread_id, |status| {
            status.is_active() || status == PipelineStatus::NeedsDecision
        });
    }

    /// Marks a `Running` pipeline in thread `thread_id` as Stopped: a run of the thread was
    /// stopped. One waiting at its Plan Gate keeps waiting, since no stage of it runs then.
    pub(super) fn stop_running_pipeline(&self, thread_id: &str) {
        self.stop_pipeline_if(thread_id, |status| status == PipelineStatus::Running);
    }

    fn stop_pipeline_if(&self, thread_id: &str, stops: impl Fn(PipelineStatus) -> bool) {
        let mut map = lock(&self.pipelines);
        if let Some(pipeline) = map.get_mut(thread_id)
            && stops(pipeline.status)
        {
            pipeline.decision = None;

            // A plan kept for the planner that revises it is for a pipeline still to plan: one
            // stopped at its gate plans no more, and one stopped while it plans may be retried.
            if pipeline.status == PipelineStatus::AwaitingGate {
                pipeline.revised_plan = None;
            }

            pipeline.stop("stopped by engineer");
            self.persist_pipelines(&mut map);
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

        let effort = ended.state().effort.clone();
        let stopped = ended.state().cancel_asked.is_some();
        let (ended_id, reply_text, failure, is_follow_up, is_read_only, denied, pull_text) = {
            let state = ended.state();
            (
                state.header.id.clone(),
                state.reply_without_pull_text(),
                state.failure(),
                state.header.follow_up.is_some(),
                state.header.read_only,
                state
                    .last_denied_permission()
                    .filter(|d| d.after_last_message),
                state
                    .pull_text()
                    .map(|(title, body)| PullText { title, body }),
            )
        };

        let writable_follow_up = is_follow_up && !is_read_only;

        // Read before the pipelines are locked for good.
        let unimplemented = ended_well
            .then(|| self.unimplemented(thread_id, ended))
            .flatten();

        let mut turn = EndedTurn {
            id: ended_id,
            reply: reply_text,
            failure,
            ended_well,
            read_only: is_read_only,
            writable_follow_up,
            denied,
            pull_text,
            unimplemented,
            effort,
            refused: self.refuse_going_on(thread_id).err(),
        };
        let (settled, concerned) = {
            // In `start_pipeline`'s order, which holds both while it checks the same.
            let starting = lock(&self.starting_pipelines);
            let mut map = lock(&self.pipelines);
            let Some(pipeline) = map.get(thread_id) else {
                return;
            };
            if turn.answers(pipeline) && turn.refused.is_none() {
                turn.refused = refuse_beside_another(&map, &starting, pipeline).err();
            }

            drop(starting);

            let on_stage =
                pipeline.status == PipelineStatus::Running && pipeline.is_on_run(&turn.id);
            let before = (on_stage || turn.answers(pipeline)).then(|| pipeline.clone());
            let concerned = before.is_some();

            let settled = panics::catch(|| self.take_in_turn(&mut map, thread_id, turn))
                .unwrap_or_else(|why| {
                    // Under the same lock, so nothing came between.
                    if let Some(before) = before {
                        self.fail_after_panic(&mut map, before, why);
                    }

                    Settled::Changed(None)
                });

            (settled, concerned)
        };

        // From here on the pipeline's status says whether it goes on.
        self.answer_taken(thread_id);

        match settled {
            Settled::Unchanged => {}
            Settled::Changed(left) => {
                self.pipeline_changed();
                if let Some(ended) = left {
                    self.tell_autopilot_end(&ended);
                }
            }
            Settled::Stage(step, left) => {
                if let Some(ended) = left {
                    self.tell_autopilot_end(&ended);
                }

                // One that goes on is told of there, should its next stage not start.
                let rests = matches!(step, Step::Rest);
                self.carry_on(thread_id, step);
                if !rests {
                    return;
                }
            }
        }

        let status = self.pipeline(thread_id).map(|pipeline| pipeline.status);
        if concerned && status.is_some_and(|status| is_news(status, stopped)) {
            self.tell_where_it_stopped(thread_id);
        }
    }

    /// Refuses that pipeline `id`, which waits for the engineer's decision, runs again in this
    /// window: another holds it, or runs one for its issue or pull request, which a pipeline that
    /// waits does not keep from starting. Passes for a pipeline that does not wait for one.
    /// [`refuse_beside_another`] looks at this window's own.
    ///
    /// # Errors
    ///
    /// [`Error::PipelineConflict`] when another window holds it ([`held_elsewhere`]),
    /// [`Error::PipelineActive`] when another is active for the same item, and as
    /// [`Runner::claim_owner`].
    fn refuse_going_on(&self, id: &str) -> Result<()> {
        let waits = |pipeline: &PipelineRun| pipeline.status == PipelineStatus::NeedsDecision;
        if !self.pipeline(id).as_ref().is_some_and(waits) {
            return Ok(());
        }

        let Some(waiting) = self.refreshed_pipeline(id).filter(waits) else {
            return Ok(());
        };

        self.refuse_if_held_elsewhere(&waiting)?;
        self.refuse_if_active_in_file(waiting.item(), Some(id))?;

        self.claim_owner().map(drop)
    }

    /// Marks thread `id` busy while the turn that may answer its pipeline's decision is taken in:
    /// from before the turn's end is logged, which frees the thread, until the pipeline says
    /// whether it goes on. An Apply or an Open PR in between would end the thread its reviews are
    /// about to run in. Over when dropped, or once [`Runner::answer_taken`].
    pub(super) fn taking_answer(self: &Arc<Self>, id: &str) -> Option<TakingAnswer> {
        let waits = lock(&self.pipelines)
            .get(id)
            .is_some_and(|pipeline| pipeline.status == PipelineStatus::NeedsDecision);
        if !waits {
            return None;
        }

        lock(&self.taking_answers).insert(id.to_owned());

        Some(TakingAnswer {
            runner: Arc::clone(self),
            id: id.to_owned(),
        })
    }

    /// Whether an answer is being taken in, in any thread ([`Runner::taking_answer`]).
    pub(super) fn taking_any_answer(&self) -> bool {
        !lock(&self.taking_answers).is_empty()
    }

    /// Whether [`Runner::taking_answer`] holds thread `id`.
    pub(super) fn takes_answer(&self, id: &str) -> bool {
        lock(&self.taking_answers).contains(id)
    }

    fn answer_taken(&self, id: &str) {
        lock(&self.taking_answers).remove(id);
    }

    /// Puts `before` back in `map`, a pipeline as it was until taking in the end of its stage's run
    /// panicked, and fails that stage with `why`. It may have moved on to a stage no run is coming
    /// for, or be half changed.
    fn fail_after_panic(
        &self,
        map: &mut HashMap<String, PipelineRun>,
        mut before: PipelineRun,
        why: String,
    ) {
        if let Some(pipeline) = map.get_mut(&before.id) {
            // It may have been saved since: the copy is this process's change to that.
            before.seen = pipeline.seen;
            if before.status == PipelineStatus::NeedsDecision {
                before.leave_to_its_engineer();
            }
            before.fail_at(before.current_stage, why);
            *pipeline = before;
            // Saving may be what panicked: the failure then stands in this window.
            drop(panics::catch(|| self.persist_pipelines(map)));
        }
    }

    /// Records the end of `turn`, a run's in thread `thread_id`, in the thread's pipeline in
    /// `map`, and saves it.
    fn take_in_turn(
        &self,
        map: &mut HashMap<String, PipelineRun>,
        thread_id: &str,
        turn: EndedTurn,
    ) -> Settled {
        let Some(pipeline) = map.get_mut(thread_id) else {
            return Settled::Unchanged;
        };
        let answers = turn.answers(pipeline);
        let history_updated =
            record_pipeline_follow_up(pipeline, &turn.id, turn.writable_follow_up);

        // Logged only for a writable turn that ended well: the latest one that wrote the
        // pull request's text has the say.
        let text_updated = turn.pull_text.is_some();
        if text_updated {
            pipeline.pull_text = turn.pull_text;
        }

        if answers
            && let Some(mut step) = apply_decision_follow_up(
                pipeline,
                &turn.id,
                &turn.reply,
                turn.unimplemented.clone(),
            )
        {
            if let Step::Launch(next) = step {
                if let Some(refused) = &turn.refused {
                    // The answer's work is kept, and Retry runs the reviews it waits for.
                    pipeline.fail_at(next, error_chain(refused));
                    step = Step::Rest;
                } else {
                    pipeline.owner_pid = Some(std::process::id());
                }
            }

            let left = pipeline.left_when_done(step);
            self.persist_pipelines(map);

            return Settled::Stage(step, left);
        }

        if pipeline.status != PipelineStatus::Running {
            let left = (pipeline.status == PipelineStatus::Completed
                && pipeline.leave_to_its_engineer())
            .then(|| Box::new(pipeline.clone()));
            if !(history_updated || text_updated || left.is_some()) {
                return Settled::Unchanged;
            }

            self.persist_pipelines(map);

            return Settled::Changed(left);
        }

        if !pipeline.is_on_run(&turn.id) {
            return Settled::Unchanged;
        }

        let current = pipeline.current_stage;
        // Kept as the run began too, unless it was so quick that its stage did not name it.
        pipeline.stages[current].effort_ran = turn.effort;
        let denied = turn.denied.as_ref();

        let outcome = if turn.ended_well {
            let outcome =
                evaluate_stage_turn(pipeline, &turn.id, &turn.reply, turn.read_only, denied);
            match turn.unimplemented {
                Some(why)
                    if outcome == StageOutcome::Continue
                        && pipeline.stages[current].kind == StageKind::Implement =>
                {
                    pipeline.stages[current].error = Some(why);
                    StageOutcome::Failed
                }
                _ => outcome,
            }
        } else {
            pipeline.stages[current].error =
                Some(stage_failure(turn.failure, denied, turn.read_only));
            StageOutcome::Failed
        };
        let step = apply_stage_outcome(pipeline, current, outcome);
        // Saved with the pipeline's end: a Postil that closes before the step is taken
        // leaves it said, never a completed pipeline that will be finished some day.
        // One that stopped for a decision on the way was left to the engineer then.
        if matches!(step, Step::Done { read_only: false })
            && pipeline.autopilot_step().is_some()
            && pipeline.autopilot_end.is_none()
        {
            pipeline.autopilot_end = Some(AutopilotEnd::UnderWay);
        }

        let left = pipeline.left_when_done(step);

        #[cfg(test)]
        self.panic_if("stage end");

        self.persist_pipelines(map);

        Settled::Stage(step, left)
    }

    /// Does what `step` says once a stage's end is recorded for the pipeline of `thread_id`:
    /// launches its next stage, or ends it.
    fn carry_on(self: &Arc<Self>, thread_id: &str, step: Step) {
        match step {
            // A stage that starts tells the page itself.
            Step::Launch(next) => {
                let refused = self.over_quota(thread_id, next).or_else(|| {
                    let launched = self.launch_next_pipeline_stage(thread_id, next, None);
                    launched.err().map(|error| error_chain(&error))
                });
                if let Some(why) = refused {
                    let failed = self.fail_unstarted_stage(thread_id, next, why);
                    self.pipeline_changed();
                    if failed {
                        self.tell_where_it_stopped(thread_id);
                    }
                }
            }
            Step::Done { read_only } => {
                let ended = panics::catch(|| {
                    if read_only {
                        drop(self.end_thread(thread_id, crate::run::Ending::Discard));
                    }

                    self.pipeline_changed();
                    // The turn's end is logged and its slot let go by now: the step takes the
                    // thread's lock as the page's own Open PR and Push do.
                    let step = self.pipeline(thread_id).map(|p| p.step_under_way());
                    match step {
                        Some(true) => self.take_autopilot_step(thread_id),
                        Some(false) if !read_only => self.check_own_work(thread_id),
                        _ => {}
                    }
                });
                self.end_panicked_step(thread_id, ended);
            }
            Step::Rest => self.pipeline_changed(),
        }
    }

    /// Takes the step Autopilot promises of pipeline `id`, which it launched and which just
    /// completed ([`PipelineRun::autopilot_step`]): opens its draft pull request, or pushes
    /// its fix, as the page's own actions do ([`Runner::open_pull_request`],
    /// [`Runner::push_pull_request`]), with everything those refuse. The checks run here, on
    /// the thread that ended the turn; `git push` and `gh` on the pull request thread. What
    /// came of it is kept with the pipeline ([`AutopilotEnd`]) and told to Autopilot's
    /// history; nothing is tried a second time. Nothing for a pipeline with no such step, or
    /// one whose step is not marked under way (its end did not ask for it). Autopilot turned
    /// off since the launch takes no further step (owner's choice, issue #276): the pipeline
    /// finished its stage, and its pull request is the engineer's to open or push, as for
    /// their own pipeline.
    ///
    /// Before it, the command the engineer set for the repository in Settings checks the work
    /// ([`Runner::check_work`]), and the step is taken only at the commit it passed on; with no
    /// command set, or one that does not pass, it is the engineer's.
    fn take_autopilot_step(self: &Arc<Self>, id: &str) {
        let Some(pipeline) = self.pipeline(id) else {
            return;
        };
        let Some(step) = pipeline.autopilot_step() else {
            return;
        };

        if !pipeline.step_under_way() {
            return;
        }

        let left = self
            .autopilot_turned_off()
            .or_else(|| self.left_to_the_engineer(&pipeline, step));
        if let Some(why) = left {
            self.end_autopilot_step(id, AutopilotEnd::Left { why });
            // The work is the engineer's now, as their own pipeline's is.
            self.check_own_work(id);

            return;
        }

        let Some(command) = self.check_command() else {
            let why = "Settings, Autopilot, has no check command for this repository".to_owned();
            self.end_autopilot_step(id, AutopilotEnd::Left { why });

            return;
        };

        let runner = Arc::clone(self);
        let thread = id.to_owned();
        let after = move |checked| {
            let ended = panics::catch(|| runner.take_checked_step(&thread, step, checked));
            runner.end_panicked_step(&thread, ended);
        };
        if let Err(error) = self.check_work(id, command, after) {
            self.end_refused_step(id, step, &error);
        }
    }

    /// Fails the step for thread `id` when `ended` says that what took it panicked: a step still
    /// under way then has nobody to end it.
    fn end_panicked_step(&self, id: &str, ended: std::result::Result<(), String>) {
        if let Err(why) = ended
            && self
                .pipeline(id)
                .is_some_and(|pipeline| pipeline.step_under_way())
        {
            self.end_autopilot_step(id, AutopilotEnd::Failed { why });
        }
    }

    /// Goes on with `step` for thread `id` once the engineer's check `checked` its work: takes it
    /// when that passed, and ends it otherwise.
    fn take_checked_step(
        self: &Arc<Self>,
        id: &str,
        step: AutopilotStep,
        checked: Option<Checked>,
    ) {
        let end = match checked {
            // Turned off, or its issue closed, while the check ran: no further step, as before one.
            Some(Checked::Passed(tip)) => match self.autopilot_turned_off().or_else(|| {
                self.pipeline(id)
                    .and_then(|pipeline| self.issue_closed_meanwhile(&pipeline, step))
            }) {
                None => match self.risk_of_sending(id, step, &tip) {
                    None => return self.send_checked(id, step, &tip),
                    Some(why) => AutopilotEnd::Asks { why },
                },
                Some(why) => AutopilotEnd::Left { why },
            },
            Some(Checked::Not(why)) => AutopilotEnd::Left { why },
            None => AutopilotEnd::Failed {
                why: "Postil could not run your check".to_owned(),
            },
        };
        self.end_autopilot_step(id, end);
    }

    /// Why the engineer is to read the work of thread `id` at commit `tip` before `step` sends it
    /// to GitHub (owner's choice, 2026-12-27), or `None` when it may go: it changes what runs with
    /// the repository's rights or who may do what ([`sensitive_kind`]), which a push alone can
    /// start, or a submodule, whose changes are not in it. Work that cannot be read is not known to
    /// be safe. Every commit counts, as each is sent, but of a fix only what the pull request does
    /// not have yet.
    fn risk_of_sending(&self, id: &str, step: AutopilotStep, tip: &str) -> Option<String> {
        let changed = self.thread_record(id).map(|thread| {
            let pushed = thread
                .pull_request
                .and_then(|pr| pr.last_pushed)
                .filter(|_| step == AutopilotStep::Push);

            self.repo
                .changed_with_submodules(&pushed.unwrap_or(thread.fork), tip)
        });
        let Some(Ok(changed)) = changed else {
            return Some("what it changes could not be read".to_owned());
        };

        changed.iter().find_map(|(path, is_submodule)| {
            let kind = if *is_submodule {
                "a submodule"
            } else {
                sensitive_kind(path)?
            };

            Some(format!(
                "it changes {kind}: {}",
                crate::review::one_line(path)
            ))
        })
    }

    /// Why Autopilot takes no further step, when it was turned off.
    fn autopilot_turned_off(&self) -> Option<String> {
        let check = lock(&self.autopilot_on).clone();

        check
            .is_some_and(|on| !on())
            .then(|| "Autopilot was turned off".to_owned())
    }

    /// Takes `step` for thread `id`, whose work the engineer's check passed at commit `tip`.
    fn send_checked(self: &Arc<Self>, id: &str, step: AutopilotStep, tip: &str) {
        #[cfg(test)]
        self.panic_if("checked");

        let runner = Arc::clone(self);
        let thread = id.to_owned();
        let after = move |failure: Option<String>| {
            let end = failure.map_or(AutopilotEnd::Done, |why| AutopilotEnd::Failed { why });
            runner.end_autopilot_step(&thread, end);
        };
        let started = match step {
            AutopilotStep::Open => {
                self.open_pull_request(id, Some(super::OpenOnly::Checked(tip)), after)
            }
            AutopilotStep::Push => self.push_pull_request_then(id, Some(tip), after),
        };
        if let Err(error) = started {
            self.end_refused_step(id, step, &error);
        }
    }

    /// Ends `step` for thread `id`, which `error` refused: left when it is refused because the
    /// engineer got there first, as the work is theirs, and failed otherwise.
    fn end_refused_step(&self, id: &str, step: AutopilotStep, error: &Error) {
        let theirs = match error {
            Error::TurnRunning => Some("you started work in its thread".to_owned()),
            _ => self.taken_by_the_engineer(id, step),
        };
        let end = match theirs {
            Some(why) => AutopilotEnd::Left { why },
            None => AutopilotEnd::Failed {
                why: error_chain(error),
            },
        };
        self.end_autopilot_step(id, end);
    }

    /// Why no pull request is opened for `pipeline` by `step`, when its issue was closed on
    /// GitHub since it began.
    fn issue_closed_meanwhile(
        &self,
        pipeline: &PipelineRun,
        step: AutopilotStep,
    ) -> Option<String> {
        let number = pipeline.number;

        (step == AutopilotStep::Open && self.is_issue_closed(number))
            .then(|| format!("issue #{number} was closed on GitHub while it was worked on"))
    }

    /// Why `step` for thread `id` is the engineer's already, when it is: their own opening or
    /// push of it under way in this window, or a pull request they opened.
    fn taken_by_the_engineer(&self, id: &str, step: AutopilotStep) -> Option<String> {
        if self.pull_work_under_way(id) {
            return Some("your own work on its pull request was under way".to_owned());
        }
        let opened = step == AutopilotStep::Open
            && self
                .thread_record(id)
                .is_some_and(|thread| thread.pull_request.is_some());
        opened.then(|| "its pull request was opened already".to_owned())
    }

    /// Why Autopilot does not take `step` for `pipeline`, which completed, and leaves its
    /// work where an engineer's own pipeline stops; `None` when it takes it. A finding no
    /// judge ruled on is unreviewed work; a pull request with no text of the agent's would
    /// be opened with one Postil put together; a thread that holds nothing its pull request
    /// lacks has nothing to push; and work whose checks failed, or that ran none, by its run
    /// logs is not known to hold ([`evidence::unproven`]).
    fn left_to_the_engineer(&self, pipeline: &PipelineRun, step: AutopilotStep) -> Option<String> {
        let unruled = pipeline
            .findings
            .iter()
            .filter(|finding| finding.verdict.is_none())
            .count();
        if unruled > 0 {
            return Some(format!(
                "{unruled} of the reviewers' {} findings carry no verdict",
                pipeline.findings.len()
            ));
        }

        if let Some(why) = self.taken_by_the_engineer(&pipeline.id, step) {
            return Some(why);
        }

        if let Some(why) = self.issue_closed_meanwhile(pipeline, step) {
            return Some(why);
        }

        let nothing_to_send = match step {
            AutopilotStep::Open => pipeline
                .pull_text
                .is_none()
                .then(|| "the agent wrote no title and text for the pull request".to_owned()),
            AutopilotStep::Push => {
                let ahead = self
                    .thread_record(&pipeline.id)
                    .is_some_and(|thread| Self::has_unapplied_or_unpushed(&thread));
                (!ahead).then(|| "its thread holds no commit the pull request lacks".to_owned())
            }
        };

        nothing_to_send.or_else(|| match self.checks_of(pipeline.work_runs()) {
            Ok(checks) => evidence::unproven(&checks),
            Err(error) => Some(format!(
                "its checks could not be read: {}",
                error_chain(&error)
            )),
        })
    }

    /// Tells Autopilot's history what came of the step for `ended`, its end set.
    fn tell_autopilot_end(&self, ended: &PipelineRun) {
        let told = lock(&self.autopilot_ended_callback).clone();
        if let Some(tell) = told {
            tell(self.repo.root(), ended);
        }
    }

    /// The engineer dealt with the work of pipeline `id`: what Autopilot asked them of it
    /// ([`AutopilotEnd::Asks`]) is answered, and is not said again of work added to it later.
    pub(super) fn answer_autopilot(&self, id: &str) {
        let answered = {
            let mut map = lock(&self.pipelines);
            let Some(pipeline) = map.get_mut(id) else {
                return;
            };
            if !matches!(pipeline.autopilot_end, Some(AutopilotEnd::Asks { .. })) {
                return;
            }

            pipeline.autopilot_end = Some(AutopilotEnd::Done);
            let answered = pipeline.clone();
            self.persist_pipelines(&mut map);

            answered
        };

        let told = lock(&self.autopilot_answered_callback).clone();
        if let Some(tell) = told {
            tell(self.repo.root(), &answered);
        }

        self.pipeline_changed();
    }

    /// Records what came of Autopilot's step for pipeline `id`, and tells Autopilot's history
    /// and the page. The history first: a page that sees the pipeline's step ended finds it
    /// there.
    fn end_autopilot_step(&self, id: &str, end: AutopilotEnd) {
        let Some(mut ended) = self.pipeline(id) else {
            return;
        };
        ended.autopilot_end = Some(end.clone());
        self.tell_autopilot_end(&ended);
        {
            let mut map = lock(&self.pipelines);
            if let Some(pipeline) = map.get_mut(id) {
                pipeline.autopilot_end = Some(end);
                self.persist_pipelines(&mut map);
            }
        }

        self.pipeline_changed();
    }

    /// Why the turn of `ended`, which ended well in thread `thread_id`, implemented nothing a
    /// pull request would hold. `None` when it did, when it is no implementer's turn
    /// ([`implements`]: no other turn reads the thread's record for this), when it asked for
    /// a decision, or when the record cannot be read. The run's end is committed by now
    /// ([`Runner::record_end_snapshot`]), so the record and the worktree say what it left.
    /// In the order looked at: Postil could not commit what it left (the work is then still
    /// in its worktree, and the run says why); its worktree is on another branch than the
    /// thread's, which is the one pushed; the thread is where it started; or its commits
    /// change no file. Marked completed, the pipeline would have its reviewers read nothing
    /// and offer a pull request that is then refused.
    fn unimplemented(&self, thread_id: &str, ended: &Run) -> Option<String> {
        let (id, reply, writable_follow_up, refused, uncommitted, problem) = {
            let state = ended.state();
            let read_only = state.header.read_only;
            (
                state.header.id.clone(),
                state.reply(),
                state.header.follow_up.is_some() && !read_only,
                state
                    .last_denied_permission()
                    .filter(|denied| denied.after_last_message)
                    .map(|denied| denied.describe(read_only)),
                state.snapshot(super::Point::Before).is_some()
                    && state.snapshot(super::Point::After).is_none(),
                state.problem.clone(),
            )
        };
        let unreadable = match lane::decision_escalation(&reply) {
            Some(lane::Escalation::Asked(_)) => return None,
            Some(lane::Escalation::Unreadable(why)) => Some(why),
            None => None,
        };

        let (kind, status) = lock(&self.pipelines)
            .get(thread_id)
            .filter(|pipeline| implements(pipeline, &id, writable_follow_up))
            .map(|pipeline| (pipeline.kind, pipeline.status))?;
        // It may be a second question, whatever an answer cut short left in the thread.
        if status == PipelineStatus::NeedsDecision
            && let Some(why) = &unreadable
        {
            return Some(unreadable_decision(why, &reply));
        }

        if uncommitted {
            return Some(format!(
                "the implementer's changes could not be committed and are still in its \
                 worktree: {}",
                problem.as_deref().unwrap_or("no snapshot was taken")
            ));
        }

        let thread = self.thread_record(thread_id)?;
        let on = self
            .home
            .as_deref()
            .filter(|_| thread.path.is_dir())
            .and_then(|home| thread::open(&self.repo, home, &thread).ok())
            .and_then(|tree| tree.branch().ok());
        if let Some(on) = on.filter(|on| *on != thread.branch) {
            let on = if on.is_empty() {
                "with HEAD detached".to_owned()
            } else {
                format!("on branch {on}")
            };

            return Some(format!(
                "the implementer left its worktree {on}, not on the thread's branch {}, the \
                 one a pull request is pushed from — Retry runs it again",
                thread.branch
            ));
        }

        let left = if thread.tip == thread.fork {
            "left no commit"
        } else if self
            .repo
            .changed_paths(&thread.fork, &thread.tip)
            .is_ok_and(|changed| changed.is_empty())
        {
            "left commits that change no file"
        } else {
            return None;
        };

        if let Some(why) = unreadable {
            return Some(unreadable_decision(&why, &reply));
        }

        Some(nothing_implemented(left, kind, &reply, refused.as_deref()))
    }

    /// Launches stage `stage_index`, which the pipeline of thread `thread_id` waits for. A panic is
    /// an error like any other, so the caller fails the stage or puts the pipeline back.
    fn launch_next_pipeline_stage(
        self: &Arc<Self>,
        thread_id: &str,
        stage_index: usize,
        revision_feedback: Option<&str>,
    ) -> Result<()> {
        panics::catch(|| self.launch_stage_now(thread_id, stage_index, revision_feedback))
            .unwrap_or_else(|problem| Err(Error::Internal(problem)))
    }

    fn launch_stage_now(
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

        let prompt_text = self.build_stage_prompt(&pipeline, stage_index, revision_feedback);
        let record = self.open_thread(thread_id)?;
        let place = Place::Open(Box::new(record));
        let new = stage_run(&pipeline, stage_index, pipeline.team_memory(), place);

        // Record `stage.run_id` inside `launch`'s content closure (before `start()` spawns the
        // agent thread) so `advance_pipeline` always observes it even if the agent exits rapidly.
        // Checked again there, under the lock: a stop that came in since the check above (the
        // engineer stopping or discarding the pipeline while its stage was launching) refuses
        // the run, so no agent works for a stopped pipeline.
        let mut recorded_run_id: Option<String> = None;
        let mut prior_implement_run_id: Option<Option<String>> = None;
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
                    prior_implement_run_id = Some(stored.implement_run_id.clone());
                    stored.implement_run_id = Some(owned.clone());
                }

                self.persist_pipelines(&mut map);
            }

            recorded_run_id = Some(owned);

            Ok(Content::text(prompt_text))
        });
        if let Err(error) = launch_result {
            if let Some(run_id) = recorded_run_id {
                let mut map = lock(&self.pipelines);
                if let Some(stored) = map.get_mut(thread_id)
                    && let Some(st) = stored.stages.get_mut(stage_index)
                    && st.run_id.as_deref() == Some(run_id.as_str())
                {
                    st.run_id = None;
                    if let Some(prev) = prior_implement_run_id
                        && stored.implement_run_id.as_deref() == Some(run_id.as_str())
                    {
                        stored.implement_run_id = prev;
                    }
                    self.persist_pipelines(&mut map);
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

        // Load the PR diff for all pull-request pipelines (both read-only PR reviews and
        // writable Fix PR / CI / conflict runs) so agents see the full PR changes up front.
        let diff = match pipeline.kind {
            WorkKind::PullRequest => self.pr_diff(pipeline),
            WorkKind::Issue => None,
        };
        let task = pipeline.task_context(diff);
        let mem_block = pipeline.memory_block();
        let stage = &pipeline.stages[stage_index];
        let profile = PromptProfile::of(&stage.agent);
        let conflict_base_oid = pipeline
            .resolve_conflicts
            .then_some(pipeline.conflict_base_oid.as_deref())
            .flatten();
        let base = match (effective_kind, stage.kind) {
            (WorkKind::Issue, StageKind::Plan) => lane::plan_prompt(
                &task,
                &mem_block,
                &lane::PlanInputs {
                    revised: pipeline.revised_plan.as_ref(),
                    revision_feedback: revision_feedback.or(pipeline.revision_feedback.as_deref()),
                    ci_context: pipeline.ci_context.as_deref(),
                    extra_instructions: pipeline.extra_instructions.as_deref(),
                    conflict_base_oid,
                },
                profile,
            ),
            (WorkKind::Issue, StageKind::PlanJudge) => lane::plan_judge_prompt(
                &task,
                &mem_block,
                &lane::PlanJudgeInputs {
                    plan_text: pipeline.plan_reply.as_deref().unwrap_or(""),
                    plan_doc: pipeline.plan.as_ref(),
                    ci_context: pipeline.ci_context.as_deref(),
                    extra_instructions: pipeline.extra_instructions.as_deref(),
                    conflict_base_oid,
                },
                profile,
            ),
            (WorkKind::Issue, StageKind::Implement) => {
                let accepted = pipeline.accepted_proposal_items();
                lane::issue_implement_prompt(
                    &task,
                    &mem_block,
                    &lane::ImplementInputs {
                        lane: pipeline.lane,
                        plan: pipeline.plan.as_ref(),
                        plan_standing: pipeline.plan_standing(),
                        accepted_proposals: &accepted,
                        extra_instructions: pipeline.extra_instructions.as_deref(),
                        ci_context: pipeline.ci_context.as_deref(),
                        with_team_memory_hint: pipeline.use_memory,
                        resolve_conflicts: pipeline.resolve_conflicts,
                        conflict_base_oid,
                        writes_pull_request: pipeline.kind == WorkKind::Issue,
                    },
                )
            }
            (WorkKind::Issue, StageKind::ReviewPropose) => {
                let work = self.work_for_issue_review(pipeline, mem_block);
                review::propose_prompt(&work, profile)
            }
            (WorkKind::Issue, StageKind::ReviewJudge) => {
                let work = self.work_for_issue_review(pipeline, mem_block);
                let mut prompt = review::judge_prompt(&work, &pipeline.findings);
                // The judge that fixes writes last, so the pull request's text is its to say.
                if pipeline.kind == WorkKind::Issue {
                    prompt.push_str(&lane::pull_request_ask_of_judge());
                }

                prompt
            }
            (WorkKind::PullRequest, StageKind::Plan) => {
                lane::pr_context_prompt(&task, &mem_block, profile)
            }
            (WorkKind::PullRequest, StageKind::ReviewPropose) => {
                lane::pr_review_prompt(&task, &mem_block, pipeline.plan.as_ref(), profile)
            }
            (
                WorkKind::PullRequest,
                StageKind::ReviewJudge | StageKind::Implement | StageKind::PlanJudge,
            ) => lane::pr_synthesis_prompt(&task, &mem_block, &pipeline.findings, profile),
        };

        self.dressed_stage_prompt(pipeline, stage, &base)
    }

    /// `base`, the prompt of `stage`, with what every stage's prompt gets around it: the
    /// repository's standards and the agent's skills.
    fn dressed_stage_prompt(
        &self,
        pipeline: &PipelineRun,
        stage: &PipelineStageRecord,
        base: &str,
    ) -> String {
        let work = pipeline.stage_work();
        let role = standards::for_pipeline_stage(work, stage.kind);
        // A PR pipeline runs inside a checkout of `pull/<n>/head`: keep trusted inline rules from
        // `self.repo.root()`, but never direct the agent to read the PR's own `AGENTS.md` or
        // `CLAUDE.md`.
        let guidance = self.guidance(
            role,
            pipeline.kind == WorkKind::PullRequest,
            pipeline.team_memory(),
        );
        let with_standards = standards::attach_to_prompt(base, role, &guidance);
        let (skill_task, access) = skills::for_pipeline_stage(work, stage.kind, stage.read_only);

        skills::apply_to_prompt(&with_standards, &stage.agent, skill_task, access, None)
    }

    pub(super) fn work_for_issue_review(
        &self,
        pipeline: &PipelineRun,
        memories: MemoryBlock,
    ) -> Work {
        let task = pipeline.review_task();
        let impl_id = pipeline.implement_run_id.as_deref().unwrap_or(&pipeline.id);
        let Ok(run) = self.run_by_id(impl_id) else {
            return Work {
                prompt: task,
                reply: String::new(),
                diffs: Vec::new(),
                unshown: Vec::new(),
                report: None,
                memories,
            };
        };

        let (mut work, before, after, asked) = {
            let state = run.state();
            (
                state.work(),
                state.snapshot(super::Point::Before).map(str::to_owned),
                state.snapshot(super::Point::After).map(str::to_owned),
                lane::parse_decision_request(&state.reply()).is_some(),
            )
        };
        if asked && let Some(mut answered) = self.answered_work(pipeline, before.as_deref()) {
            answered.prompt = task;
            if answered.memories.is_empty() {
                answered.memories = memories;
            }

            return answered;
        }

        work.prompt = task;
        if work.memories.is_empty() {
            work.memories = memories;
        }

        self.add_command_edits(&mut work, before.as_deref(), after.as_deref());

        work
    }

    /// The work of a `pipeline` whose implementer asked for a decision: what the turn that carried
    /// out the answer says of it, and every change from `before`, where the implementer started,
    /// to where that turn left the thread. An earlier answer that was stopped or failed may have
    /// left edits there, which the turn itself does not report. `None` when no answer was carried
    /// out.
    fn answered_work(&self, pipeline: &PipelineRun, before: Option<&str>) -> Option<Work> {
        let asked = pipeline.implement_run_id.as_deref().and_then(run_number)?;
        let answer = pipeline
            .history_run_ids
            .iter()
            .rev()
            .filter(|id| run_number(id).is_some_and(|number| number > asked))
            .filter_map(|id| self.run_by_id(id).ok())
            .find(|run| run.state().is_completed_writable_follow_up())?;
        let (mut work, after) = {
            let state = answer.state();
            (
                state.work(),
                state.snapshot(super::Point::After).map(str::to_owned),
            )
        };

        if let (Some(before), Some(after)) = (before, after)
            && let Ok(changed) = self.repo.changed_paths(before, &after)
        {
            (work.diffs, work.unshown) = self.diffs_at(before, &after, changed);
        }

        Some(work)
    }

    /// Prefilled PR title and body when opening a draft PR from an Issue pipeline thread.
    #[cfg(test)]
    pub(super) fn pipeline_pr_text(&self, thread_id: &str) -> Option<(String, String)> {
        self.pipeline_pr_text_with_changes(thread_id, &[])
    }

    /// Prefilled PR title and structured Markdown body when opening a draft PR from an Issue
    /// pipeline thread: includes `Closes #<n>`, summary (plan + implementer reply), changed
    /// files, and verification results, bounded cleanly to GitHub's body limit. Every other
    /// issue a closing keyword names is defused ([`meant_to_close`]).
    pub(super) fn pipeline_pr_text_with_changes(
        &self,
        thread_id: &str,
        changed: &[crate::repo::ChangedPath],
    ) -> Option<(String, String)> {
        let pipeline = self.pipeline_or_on_disk(thread_id)?;
        if pipeline.kind != WorkKind::Issue {
            return None;
        }

        let title = pipeline.pull_request_title();

        // Resolve the Implement stage run strictly (never fall back to a Plan stage run) and look
        // up only the latest completed writable follow-up *after* `impl_id` (skipping revised
        // plans, failed retries, and read-only reviews stored in `history_run_ids`).
        let impl_id = pipeline.implementer_run();
        let impl_num = impl_id.and_then(run_number).unwrap_or(0);
        let impl_summary = impl_id.and_then(|id| self.read_pr_run_summary(id));
        let followup_summary = pipeline.history_run_ids.iter().rev().find_map(|id| {
            let num = run_number(id)?;
            if num <= impl_num || Some(id.as_str()) == impl_id {
                return None;
            }
            self.read_completed_follow_up_summary(id)
        });

        let mut body = format!(
            "Closes #{}\n\nImplemented in Postil ({} Lane, thread {}).\n",
            pipeline.number,
            pipeline.lane.label(),
            pipeline.id
        );

        // What the files' lines in "Changes" say of each: the latest author's report.
        let report = [&followup_summary, &impl_summary]
            .into_iter()
            .flatten()
            .find_map(|summary| summary.report.as_ref());

        // The agent that did the work wrote the pull request: its title and its text as they
        // are, with the files Postil saw change. Nothing else is put together around them.
        if let Some(text) = &pipeline.pull_text {
            let written = crate::notes::closed_fences(text.body.trim());
            body.push_str(&format!("\n{written}\n"));
            if let Some(changes_md) = super::pull::format_pr_changes(changed, report) {
                push_section(&mut body, "Changes", &changes_md);
            }

            return Some(meant_to_close(
                pipeline.number,
                &title,
                &within_body(body, TEXT_GOES_ON),
            ));
        }

        // 1. Summary: plan summary/approach and/or agent implementation reply.
        let agent_reply = impl_summary
            .as_ref()
            .map(|s| super::pull::clean_pr_reply(&s.reply))
            .filter(|s| !s.is_empty());

        let followup_reply = followup_summary
            .as_ref()
            .map(|s| super::pull::clean_pr_reply(&s.reply))
            .filter(|s| !s.is_empty());

        if let Some(plan) = &pipeline.plan {
            let summary = crate::notes::closed_fences(&plan.summary);
            push_section(&mut body, "Summary", &summary);

            let approach = plan.approach.trim();
            if !approach.is_empty() && approach != plan.summary.trim() {
                let closed_approach = crate::notes::closed_fences(approach);
                push_section(&mut body, "Approach", &closed_approach);
            }

            if let Some(reply) = agent_reply {
                push_section(&mut body, "Implementation Notes", &reply);
            }
        } else if let Some(reply) = agent_reply {
            push_section(&mut body, "Summary", &reply);
        } else {
            let resolves = format!(
                "Resolves #{}: {}.",
                pipeline.number,
                review::one_line(&pipeline.title)
            );
            push_section(&mut body, "Summary", &resolves);
        }

        if let Some(reply) = followup_reply {
            push_section(&mut body, "Follow-up Updates", &reply);
        }

        // 2. Changes: files touched in fork..tip, annotated with author report reasons if present.
        if let Some(changes_md) = super::pull::format_pr_changes(changed, report) {
            push_section(&mut body, "Changes", &changes_md);
        }

        // 3. Verification: executed verification commands + report checks + plan test checklist.
        let checks = self.checks_of(pipeline.work_runs()).ok();
        let plan_tests: &[String] = pipeline.plan.as_ref().map_or(&[], |p| p.tests.as_slice());
        if let Some(verify_md) = evidence::verification(checks.as_deref(), plan_tests) {
            push_section(&mut body, "Verification", &verify_md);
        }

        Some(meant_to_close(
            pipeline.number,
            &title,
            &within_body(body, PLAN_GOES_ON),
        ))
    }
}

/// A pull request's `title` and `body` that close issue `number` and no other: the agent's
/// words may name another issue with a closing keyword, which merging would close too
/// (docs/design.md, "Closing keywords").
fn meant_to_close(number: u64, title: &str, body: &str) -> (String, String) {
    let only = |text: &str| defuse(text, Some(number), Markup::Markdown);
    (only(title), only(body))
}

/// Adds a section `title` that holds `text` to a pull request's `body`.
fn push_section(body: &mut String, title: &str, text: &str) {
    body.push_str(&format!("\n### {title}\n{text}\n"));
}

/// What a pull request's body put together from the plan ends on when it was cut.
const PLAN_GOES_ON: &str = "(The plan goes on; the rest is in Postil.)";

/// What a pull request's body the agent wrote ends on when it was cut.
const TEXT_GOES_ON: &str = "(The text goes on; the rest is in Postil.)";

/// A pull request's `body` in what GitHub takes of one, ending on `goes_on` when it was cut.
fn within_body(mut body: String, goes_on: &str) -> String {
    if body.chars().count() > super::pull::BODY_LENGTH {
        let cut: String = body.chars().take(super::pull::BODY_LENGTH).collect();
        // A cut inside a code block would put the line below inside it.
        body = crate::notes::closed_fences(&cut).into_owned();
        body.push_str("\n\n");
        body.push_str(goes_on);
    }

    body
}

/// Keeps writable pipeline follow-ups (`NeedsDecision` answers, Fix CI, Address Comments) in
/// `history_run_ids` so `delete_runs_without_notes` never prunes them.
fn record_pipeline_follow_up(
    pipeline: &mut PipelineRun,
    ended_id: &str,
    writable_follow_up: bool,
) -> bool {
    let is_new = writable_follow_up && !pipeline.run_ids().any(|id| id == ended_id);
    if is_new {
        pipeline.history_run_ids.push(ended_id.to_owned());
    }

    is_new
}

/// Takes a follow-up turn that could write and ended well into a pipeline at `NeedsDecision`, as
/// the engineer's answer carried out, and returns what follows; `None` when it answers nothing.
/// One that asks again puts its question on the decision card. One that left nothing
/// ([`Runner::unimplemented`]) fails the pipeline, with `unimplemented` as its implementer's error.
/// Any other is the implementer's work, so the stages after the implementer's run on it.
fn apply_decision_follow_up(
    pipeline: &mut PipelineRun,
    ended_id: &str,
    reply_text: &str,
    unimplemented: Option<String>,
) -> Option<Step> {
    if pipeline.implement_run_id.as_deref() == Some(ended_id) {
        return None;
    }

    // One that asked under a Postil from before 2026-12-23 was not left as it asked.
    pipeline.leave_to_its_engineer();
    pipeline.decision = lane::parse_decision_request(reply_text);
    if pipeline.decision.is_some() {
        return Some(Step::Rest);
    }

    // Without an implementer's stage nothing asked, and nothing is left to run.
    let implementer = pipeline
        .stages
        .iter()
        .position(|stage| stage.kind == StageKind::Implement)
        .unwrap_or(pipeline.current_stage);
    if let Some(why) = unimplemented {
        // The answer was carried out in words only: the edits made before the question were
        // put back, so the thread holds nothing, and its implementer's stage says so.
        pipeline.fail_at(implementer, why);

        return Some(Step::Rest);
    }

    // The implementer's run stays the one that asked: the work starts there, answers cut short
    // included ([`Runner::answered_work`]).
    //
    // A Postil from before 2026-12-23 marked these skipped as the implementer asked.
    for later in pipeline.stages.iter_mut().skip(implementer + 1) {
        later.status = StageStatus::Pending;
    }

    pipeline.status = PipelineStatus::Running;

    Some(pipeline.move_on(implementer))
}

/// `text` when it is at most `max` bytes, else its start and its end with a line of dots
/// between, and how many bytes were left out. A turn's reply is every message of the turn in
/// order: what it concluded, its report and any question it stopped on are at the end, so more
/// of the end is kept than of the start.
fn head_and_tail(text: &str, max: usize) -> (String, usize) {
    if text.len() <= max {
        return (text.to_owned(), 0);
    }

    let head = text.floor_char_boundary(max / 4);
    let tail = text.ceil_char_boundary(text.len() - (max - max / 4));

    (
        format!("{}\n.....\n{}", &text[..head], &text[tail..]),
        tail - head,
    )
}

/// Writes the pipeline's review findings, each with its id and the judge's ruling when one
/// was made, for a follow-up that names them ("fix F2"). They are reviewers' text: one line
/// each, bounded, in a fence.
fn write_findings(text: &mut String, findings: &[Finding]) {
    /// The most findings listed.
    const MAX_FINDINGS: usize = 30;
    /// The most of one finding's text, and of its proposed fix, in bytes.
    const MAX_FINDING_BYTES: usize = 400;

    if findings.is_empty() {
        return;
    }

    let clip = |words: &str| {
        let line = review::one_line(words);
        let cut = line.floor_char_boundary(MAX_FINDING_BYTES);
        if cut < line.len() {
            format!("{}...", &line[..cut])
        } else {
            line
        }
    };

    let mut list = String::new();
    for finding in findings.iter().take(MAX_FINDINGS) {
        let ruling = match finding.verdict.as_ref().map(|verdict| verdict.word) {
            Some(Ruling::Accepted) => "accepted",
            Some(Ruling::Rejected) => "rejected",
            None => "not ruled on",
        };

        let place = match (&finding.path, finding.line) {
            (Some(path), Some(line)) => format!(" {}:{line}", review::one_line(path)),
            (Some(path), None) => format!(" {}", review::one_line(path)),
            (None, _) => String::new(),
        };
        write!(
            list,
            "- {} [{ruling}]{place}: {}",
            review::one_line(&finding.id),
            clip(&finding.text)
        )
        .expect("writing to String cannot fail");
        if let Some(fix) = finding.fix.as_deref().filter(|fix| !fix.trim().is_empty()) {
            write!(list, " Proposed fix: {}", clip(fix)).expect("writing to String cannot fail");
        }

        list.push('\n');
    }

    if findings.len() > MAX_FINDINGS {
        writeln!(list, "... and {} more", findings.len() - MAX_FINDINGS)
            .expect("writing to String cannot fail");
    }

    let fence = standards::fence_for(&list);
    write!(
        text,
        "\nThe reviewers' findings ({}), with what the judge ruled on each:\n\n\
         {fence}text\n{list}{fence}\n",
        findings.len()
    )
    .expect("writing to String cannot fail");
}

/// Updates pipeline and stage statuses from `outcome` and returns the next transition step.
fn apply_stage_outcome(pipeline: &mut PipelineRun, current: usize, outcome: StageOutcome) -> Step {
    match outcome {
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
        StageOutcome::NeedsDecision => {
            // The stages after it wait for the answer ([`apply_decision_follow_up`]).
            pipeline.leave_to_its_engineer();
            pipeline.stages[current].status = StageStatus::Completed;
            pipeline.status = PipelineStatus::NeedsDecision;
            Step::Rest
        }
        StageOutcome::Continue => {
            pipeline.stages[current].status = StageStatus::Completed;
            pipeline.move_on(current)
        }
    }
}

#[cfg(test)]
mod prompt_set;
#[cfg(test)]
mod tests;
