//! Hub Planning Mode: persistent planning sessions, conversational Planner / Judge prompts,
//! structured plan extraction, sub-issue breakdown, and GitHub issue Markdown formatting.
//!
//! Sessions are stored globally under Postil's config directory (`plans.json`) so engineers can
//! draft, refine, and switch across plans for any monitored Hub repository without changing the
//! open workspace.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Deserializer, Serialize};

use crate::error::{Error, Result};
use crate::files::{self, Stored, load_versioned, save_json};
use crate::lane::{PlanDocument, PlanJudgeResult, PlanStep, parse_plan};
use crate::memory::HubMemoryHit;
use crate::sync::lock;
use crate::usage::now_secs;

const PLANS_VERSION: u32 = 1;
const MAX_PLANS: usize = 200;

/// Deserializes any present JSON value (including explicit `null`) into `Some(value)` so
/// `Option<Option<T>>` distinguishes omitted fields (`None`) from explicit `null` (`Some(None)`).
fn deserialize_some<'de, T, D>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// Lifecycle state of one planning session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PlanStatus {
    Drafting,
    Running,
    Ready,
    Published,
}

/// Speaker / stage role for one turn inside a planning thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PlanTurnRole {
    User,
    Planner,
    Judge,
}

/// Reference to a GitHub issue linked to a plan (either the source issue or a published issue).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkedIssue {
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) role: Option<String>,
}

/// Optional child issue draft when splitting a larger feature plan into multiple issues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanSubIssue {
    pub(crate) id: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) steps: Vec<PlanStep>,
    #[serde(default)]
    pub(crate) labels: Vec<String>,
    #[serde(default)]
    pub(crate) depends_on: Vec<String>,
    #[serde(default = "default_true")]
    pub(crate) included: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) issue_number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) issue_url: Option<String>,
}

const fn default_true() -> bool {
    true
}

/// One conversational entry in a planning session's thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanTurn {
    pub(crate) id: String,
    pub(crate) role: PlanTurnRole,
    #[serde(default)]
    pub(crate) prompt: String,
    #[serde(default)]
    pub(crate) reply: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
    pub(crate) created_at: u64,
}

/// Live streaming state attached to a running planning turn (never persisted to disk).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanLiveState {
    pub(crate) run_id: String,
    pub(crate) role: PlanTurnRole,
    pub(crate) reply: String,
    pub(crate) activity: String,
}

/// Persisted Hub planning session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PlanSession {
    pub(crate) id: String,
    pub(crate) repo_path: String,
    pub(crate) repo_name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) goal: String,
    #[serde(default)]
    pub(crate) labels: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) source_issue: Option<LinkedIssue>,
    #[serde(default)]
    pub(crate) published_issues: Vec<LinkedIssue>,
    pub(crate) status: PlanStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) document: Option<PlanDocument>,
    #[serde(default)]
    pub(crate) sub_issues: Vec<PlanSubIssue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) judge: Option<PlanJudgeResult>,
    #[serde(default)]
    pub(crate) accepted_proposals: Vec<String>,
    #[serde(default)]
    pub(crate) turns: Vec<PlanTurn>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) active_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) active_role: Option<PlanTurnRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_error: Option<String>,
    pub(crate) created_at: u64,
    pub(crate) updated_at: u64,
    /// Transient streaming snapshot populated on `GET /api/plans`.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub(crate) live: Option<PlanLiveState>,
}

impl PlanSession {
    /// True only when no planning run is active and the plan holds a substantive
    /// [`PlanDocument`] (non-empty summary plus either approach or concrete steps).
    pub(crate) fn is_ready_to_publish(&self) -> bool {
        if self.active_run_id.is_some() {
            return false;
        }
        let Some(doc) = &self.document else {
            return false;
        };
        !doc.summary.trim().is_empty() && (!doc.steps.is_empty() || !doc.approach.trim().is_empty())
    }
}

/// Request to create a new planning session.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreatePlanInput {
    pub(crate) repo_path: String,
    pub(crate) repo_name: String,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) goal: String,
    #[serde(default)]
    pub(crate) labels: Vec<String>,
    #[serde(default)]
    pub(crate) source_issue: Option<LinkedIssue>,
    #[serde(default)]
    pub(crate) agent: Option<String>,
    #[serde(default)]
    pub(crate) model: Option<String>,
}

/// Request to directly edit a planning session's document, metadata, or sub-issues.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::option_option,
    reason = "JSON PATCH distinguishes omitted fields from explicit null clears"
)]
pub(crate) struct UpdatePlanPatch {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) goal: Option<String>,
    #[serde(default)]
    pub(crate) labels: Option<Vec<String>>,
    #[serde(default)]
    pub(crate) status: Option<PlanStatus>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub(crate) document: Option<Option<PlanDocument>>,
    #[serde(default)]
    pub(crate) sub_issues: Option<Vec<PlanSubIssue>>,
    #[serde(default)]
    pub(crate) accepted_proposals: Option<Vec<String>>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub(crate) agent: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_some")]
    pub(crate) model: Option<Option<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlansFile {
    version: u32,
    next_id: u64,
    plans: Vec<PlanSession>,
}

impl Default for PlansFile {
    fn default() -> Self {
        Self {
            version: PLANS_VERSION,
            next_id: 1,
            plans: Vec::new(),
        }
    }
}

/// Parameters for [`PlanManager::begin_run`].
pub(crate) struct BeginPlanRun<'a> {
    pub(crate) id: &'a str,
    pub(crate) role: PlanTurnRole,
    pub(crate) prompt: &'a str,
    pub(crate) run_id: String,
    pub(crate) agent: Option<&'a str>,
    pub(crate) model: Option<&'a str>,
}

/// Parameters for [`PlanManager::finish_run`].
pub(crate) struct FinishPlanRun<'a> {
    pub(crate) id: &'a str,
    pub(crate) run_id: &'a str,
    pub(crate) launch_token: &'a str,
    pub(crate) role: PlanTurnRole,
    pub(crate) ok: bool,
    pub(crate) reply: &'a str,
    pub(crate) error: Option<String>,
    pub(crate) agent: Option<String>,
    pub(crate) model: Option<String>,
}

/// RAII guard preventing concurrent publish calls for the same planning session.
pub(crate) struct PublishGuard<'a> {
    manager: &'a PlanManager,
    id: String,
}

impl Drop for PublishGuard<'_> {
    fn drop(&mut self) {
        lock(&self.manager.publishing).remove(&self.id);
    }
}

/// Thread-safe store of Hub planning sessions persisted to `plans.json`.
pub(crate) struct PlanManager {
    file: Option<PathBuf>,
    state: Mutex<PlansFile>,
    /// True when `plans.json` on disk was written by a newer Postil version and must not be
    /// overwritten.
    newer: bool,
    /// Plan IDs currently publishing to GitHub (prevents duplicate concurrent publishes).
    publishing: Mutex<HashSet<String>>,
    /// Monotonic counter for unique pre-launch placeholder tokens (`pending:<n>`).
    launch_seq: AtomicU64,
}

impl PlanManager {
    /// Creates a new manager backed by `file` (or in-memory when `None`, e.g. in tests).
    pub(crate) fn new(file: Option<PathBuf>) -> Self {
        let mut newer = false;
        let mut loaded = file
            .as_deref()
            .and_then(
                |path| match load_versioned::<PlansFile>(path, PLANS_VERSION) {
                    Stored::Current(parsed) => Some(parsed),
                    Stored::Newer => {
                        newer = true;
                        None
                    }
                    Stored::Nothing => None,
                },
            )
            .unwrap_or_default();
        // Clamp `next_id` above any existing `P<n>` id so hand-edits never collide.
        let max_existing = loaded
            .plans
            .iter()
            .filter_map(|p| p.id.strip_prefix('P')?.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        if loaded.next_id <= max_existing {
            loaded.next_id = max_existing.saturating_add(1);
        }
        // A run left marked active from a previous process died with it.
        for plan in &mut loaded.plans {
            if plan.active_run_id.is_some() || plan.status == PlanStatus::Running {
                plan.active_run_id = None;
                plan.active_role = None;
                plan.status = settled_status(plan);
            }
            plan.live = None;
        }
        Self {
            file,
            state: Mutex::new(loaded),
            newer,
            publishing: Mutex::new(HashSet::new()),
            launch_seq: AtomicU64::new(1),
        }
    }

    /// Generates a unique pre-launch placeholder token (`pending:<seq>`).
    pub(crate) fn next_launch_token(&self) -> String {
        let seq = self.launch_seq.fetch_add(1, Ordering::Relaxed);
        format!("pending:{seq}")
    }

    /// Reserves `id` for publishing to GitHub, refusing concurrent publishes for the same plan.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when a publish for `id` is already in progress.
    pub(crate) fn reserve_publish(&self, id: &str) -> Result<PublishGuard<'_>> {
        let mut set = lock(&self.publishing);
        if !set.insert(id.to_owned()) {
            return Err(Error::BadRequest(format!(
                "planning session {id} is already being published"
            )));
        }
        Ok(PublishGuard {
            manager: self,
            id: id.to_owned(),
        })
    }

    /// Returns all plans sorted newest-updated first.
    pub(crate) fn list(&self) -> Vec<PlanSession> {
        let state = lock(&self.state);
        let mut plans = state.plans.clone();
        plans.sort_by(|a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| b.created_at.cmp(&a.created_at))
        });
        plans
    }

    /// Returns one plan by ID.
    pub(crate) fn get(&self, id: &str) -> Option<PlanSession> {
        lock(&self.state).plans.iter().find(|p| p.id == id).cloned()
    }

    /// Creates and persists a new planning session (reusing an existing one for the same source
    /// GitHub issue when present).
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `repo_path` or `title` is empty.
    pub(crate) fn create(&self, input: CreatePlanInput) -> Result<PlanSession> {
        let repo_path = input.repo_path.trim().to_owned();
        if repo_path.is_empty() {
            return Err(Error::BadRequest("repoPath is required".to_owned()));
        }
        let title = input.title.trim().to_owned();
        if title.is_empty() {
            return Err(Error::BadRequest("plan title cannot be empty".to_owned()));
        }
        let mut state = lock(&self.state);
        if let Some(src) = &input.source_issue
            && let Some(existing) = state.plans.iter().find(|p| {
                p.repo_path == repo_path
                    && p.source_issue
                        .as_ref()
                        .is_some_and(|i| i.number == src.number)
            })
        {
            return Ok(existing.clone());
        }
        let id = format!("P{}", state.next_id);
        state.next_id += 1;
        let now = now_secs();
        let repo_name = if input.repo_name.trim().is_empty() {
            PathBuf::from(&repo_path)
                .file_name()
                .map_or_else(|| repo_path.clone(), |n| n.to_string_lossy().into_owned())
        } else {
            input.repo_name.trim().to_owned()
        };
        let labels = clean_labels(input.labels);
        let plan = PlanSession {
            id,
            repo_path,
            repo_name,
            title,
            goal: input.goal.trim().to_owned(),
            labels,
            source_issue: input.source_issue,
            published_issues: Vec::new(),
            status: PlanStatus::Drafting,
            document: None,
            sub_issues: Vec::new(),
            judge: None,
            accepted_proposals: Vec::new(),
            turns: Vec::new(),
            active_run_id: None,
            active_role: None,
            agent: clean_opt(input.agent),
            model: clean_opt(input.model),
            last_error: None,
            created_at: now,
            updated_at: now,
            live: None,
        };
        state.plans.push(plan.clone());
        prune_plans(&mut state.plans);
        self.save_locked(&state);
        Ok(plan)
    }

    /// Applies direct edits from the user to a planning session.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] if the plan does not exist or title is blank.
    pub(crate) fn update(&self, patch: UpdatePlanPatch) -> Result<PlanSession> {
        let mut state = lock(&self.state);
        let plan = state
            .plans
            .iter_mut()
            .find(|p| p.id == patch.id)
            .ok_or_else(|| Error::BadRequest(format!("no planning session {}", patch.id)))?;
        if let Some(title) = patch.title {
            let trimmed = title.trim().to_owned();
            if trimmed.is_empty() {
                return Err(Error::BadRequest("plan title cannot be empty".to_owned()));
            }
            plan.title = trimmed;
        }
        if let Some(goal) = patch.goal {
            goal.trim().clone_into(&mut plan.goal);
        }
        if let Some(labels) = patch.labels {
            plan.labels = clean_labels(labels);
        }
        if let Some(doc) = patch.document {
            plan.document = doc;
        }
        if let Some(subs) = patch.sub_issues {
            plan.sub_issues = normalize_sub_issues(subs);
        }
        if let Some(accepted) = patch.accepted_proposals {
            plan.accepted_proposals = accepted;
        }
        if let Some(agent) = patch.agent {
            plan.agent = clean_opt(agent);
        }
        if let Some(model) = patch.model {
            plan.model = clean_opt(model);
        }
        if let Some(status) = patch.status {
            if plan.active_run_id.is_none() && status != PlanStatus::Running {
                plan.status = status;
            }
        } else if plan.active_run_id.is_none() {
            plan.status = settled_status(plan);
        }
        plan.updated_at = now_secs();
        let updated = plan.clone();
        self.save_locked(&state);
        Ok(updated)
    }

    /// Deletes a planning session unless a turn is currently running or a publish is in flight.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when the session is missing, currently running, or publishing.
    pub(crate) fn delete(&self, id: &str) -> Result<()> {
        // Hold `publishing` across `state` so `reserve_publish` cannot slip in between.
        let publishing = lock(&self.publishing);
        if publishing.contains(id) {
            return Err(Error::BadRequest(format!(
                "planning session {id} is currently publishing to GitHub"
            )));
        }
        let mut state = lock(&self.state);
        let Some(pos) = state.plans.iter().position(|p| p.id == id) else {
            return Err(Error::BadRequest(format!("no planning session {id}")));
        };
        if state.plans[pos].active_run_id.is_some() {
            return Err(Error::BadRequest(format!(
                "planning session {id} has an active run; stop it before deleting"
            )));
        }
        state.plans.remove(pos);
        self.save_locked(&state);
        drop(state);
        drop(publishing);
        Ok(())
    }

    /// Marks a planning turn or judge run as active and records the user prompt turn if present.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] if the session does not exist or already has an active run.
    pub(crate) fn begin_run(&self, req: BeginPlanRun<'_>) -> Result<PlanSession> {
        let mut state = lock(&self.state);
        let plan = state
            .plans
            .iter_mut()
            .find(|p| p.id == req.id)
            .ok_or_else(|| Error::BadRequest(format!("no planning session {}", req.id)))?;
        if plan.active_run_id.is_some() {
            return Err(Error::BadRequest(format!(
                "planning session {} already has a run in progress",
                req.id
            )));
        }
        let now = now_secs();
        if req.role == PlanTurnRole::Planner {
            if let Some(a) = clean_opt(req.agent.map(str::to_owned)) {
                plan.agent = Some(a);
            }
            plan.model = clean_opt(req.model.map(str::to_owned));
            if !req.prompt.trim().is_empty() {
                let turn_id = format!("T{}", plan.turns.len() + 1);
                plan.turns.push(PlanTurn {
                    id: turn_id,
                    role: PlanTurnRole::User,
                    prompt: req.prompt.trim().to_owned(),
                    reply: String::new(),
                    run_id: None,
                    agent: None,
                    model: None,
                    error: None,
                    created_at: now,
                });
            }
        }
        plan.active_run_id = Some(req.run_id);
        plan.active_role = Some(req.role);
        plan.status = PlanStatus::Running;
        plan.last_error = None;
        plan.updated_at = now;
        let snapshot = plan.clone();
        self.save_locked(&state);
        Ok(snapshot)
    }

    /// Replaces the placeholder launch token after `Runner::start_plan_run` returns the real
    /// `R<n>`. Returns `(updated_plan, bound)`: `bound == false` when the run was already stopped
    /// or finished before binding, so the caller should cancel any newly spawned orphan run.
    pub(crate) fn bind_active_run_id(
        &self,
        id: &str,
        launch_token: &str,
        run_id: &str,
    ) -> (Option<PlanSession>, bool) {
        let mut state = lock(&self.state);
        let Some(plan) = state.plans.iter_mut().find(|p| p.id == id) else {
            return (None, false);
        };
        if plan.active_run_id.as_deref() == Some(launch_token) {
            plan.active_run_id = Some(run_id.to_owned());
            let out = plan.clone();
            self.save_locked(&state);
            return (Some(out), true);
        }
        (Some(plan.clone()), false)
    }

    /// Records the result of a completed Planner or Judge run.
    ///
    /// Ignores stale completions whose run was already stopped or superseded by a newer run
    /// (preventing a winding-down cancelled run from clobbering a new active run).
    pub(crate) fn finish_run(&self, done: FinishPlanRun<'_>) -> Option<PlanSession> {
        let mut state = lock(&self.state);
        let plan = state.plans.iter_mut().find(|p| p.id == done.id)?;
        let matches_active = matches!(
            plan.active_run_id.as_deref(),
            Some(cur) if cur == done.run_id || cur == done.launch_token
        );
        if !matches_active {
            return None;
        }
        plan.active_run_id = None;
        plan.active_role = None;
        let now = now_secs();
        let mut display_reply = done.reply.trim().to_owned();
        let effective_ok = done.ok && !display_reply.is_empty();
        let mut effective_error = if effective_ok {
            None
        } else {
            done.error.or_else(|| {
                Some(
                    "The agent ended its turn without a reply (a tool call may have been blocked \
                     in read-only mode). Click Retry or switch models."
                        .to_owned(),
                )
            })
        };
        if effective_ok {
            match done.role {
                PlanTurnRole::Planner => {
                    let parsed = parse_plan_turn_reply(&display_reply);
                    if let Some(doc) = parsed.document {
                        plan.document = Some(doc);
                    }
                    if let Some(subs) = parsed.sub_issues {
                        plan.sub_issues = merge_sub_issues(&plan.sub_issues, subs);
                    }
                    if !parsed.prose.is_empty() {
                        display_reply = parsed.prose;
                    }
                }
                PlanTurnRole::Judge => match crate::lane::parse_plan_judge(&display_reply) {
                    Ok(judged) => {
                        plan.accepted_proposals = judged
                            .proposals
                            .iter()
                            .filter(|p| p.priority == "must" || p.priority == "should")
                            .map(|p| p.id.clone())
                            .collect();
                        plan.judge = Some(judged);
                    }
                    Err(reason) => {
                        effective_error = Some(format!(
                            "Plan Judge reply could not be parsed as JSON: {reason}"
                        ));
                    }
                },
                PlanTurnRole::User => {}
            }
        }
        let turn_id = format!("T{}", plan.turns.len() + 1);
        plan.turns.push(PlanTurn {
            id: turn_id,
            role: done.role,
            prompt: String::new(),
            reply: display_reply,
            run_id: Some(done.run_id.to_owned()),
            agent: done.agent,
            model: done.model,
            error: effective_error.clone(),
            created_at: now,
        });
        plan.last_error = effective_error;
        plan.status = settled_status(plan);
        plan.updated_at = now;
        let out = plan.clone();
        self.save_locked(&state);
        Some(out)
    }

    /// Atomically reads and clears the active run marker for `id` so a concurrent Stop cannot
    /// race with `bind_active_run_id` and leave an orphan agent running.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `id` does not exist.
    pub(crate) fn take_active_run(&self, id: &str) -> Result<(PlanSession, Option<String>)> {
        let mut state = lock(&self.state);
        let plan = state
            .plans
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| Error::BadRequest(format!("no planning session {id}")))?;
        let prev = plan.active_run_id.take();
        plan.active_role = None;
        plan.last_error = None;
        plan.status = settled_status(plan);
        plan.updated_at = now_secs();
        let out = plan.clone();
        self.save_locked(&state);
        Ok((out, prev))
    }

    /// Clears the active run marker only if it still matches `expected` (e.g., the launch token
    /// of a failed start), so a slow failure never clobbers a newer turn's active run.
    pub(crate) fn clear_active_run_if(
        &self,
        id: &str,
        expected: &str,
        error: Option<String>,
    ) -> Option<PlanSession> {
        let mut state = lock(&self.state);
        let plan = state.plans.iter_mut().find(|p| p.id == id)?;
        if plan.active_run_id.as_deref() != Some(expected) {
            return Some(plan.clone());
        }
        plan.active_run_id = None;
        plan.active_role = None;
        plan.last_error = error;
        plan.status = settled_status(plan);
        plan.updated_at = now_secs();
        let out = plan.clone();
        self.save_locked(&state);
        Some(out)
    }

    /// Clears every active run marker when Postil shuts down so no session stays stuck in
    /// `running` state across restarts.
    pub(crate) fn clear_all_active_runs(&self) {
        let mut state = lock(&self.state);
        let mut changed = false;
        let now = now_secs();
        for plan in &mut state.plans {
            if plan.active_run_id.is_some() || plan.status == PlanStatus::Running {
                plan.active_run_id = None;
                plan.active_role = None;
                plan.status = settled_status(plan);
                plan.updated_at = now;
                changed = true;
            }
        }
        if changed {
            self.save_locked(&state);
        }
    }

    /// Records published GitHub issue link(s) on a planning session.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when the session does not exist.
    pub(crate) fn record_published(
        &self,
        id: &str,
        published: Vec<LinkedIssue>,
        sub_issue_links: &[(String, u64, String)],
    ) -> Result<PlanSession> {
        let mut state = lock(&self.state);
        let plan = state
            .plans
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| Error::BadRequest(format!("no planning session {id}")))?;
        for item in published {
            if !plan
                .published_issues
                .iter()
                .any(|existing| existing.number == item.number && existing.url == item.url)
            {
                plan.published_issues.push(item);
            }
        }
        for (sub_id, number, url) in sub_issue_links {
            if let Some(sub) = plan.sub_issues.iter_mut().find(|s| s.id == *sub_id) {
                sub.issue_number = Some(*number);
                sub.issue_url = Some(url.clone());
            }
        }
        plan.status = PlanStatus::Published;
        plan.last_error = None;
        plan.updated_at = now_secs();
        let out = plan.clone();
        self.save_locked(&state);
        Ok(out)
    }

    fn save_locked(&self, state: &PlansFile) {
        if self.newer {
            return;
        }
        let Some(path) = self.file.as_deref() else {
            return;
        };
        if files::is_newer_version(path, PLANS_VERSION) {
            return;
        }
        let _guard = files::lock(&path.with_extension("lock")).ok();
        drop(save_json(path, state));
    }
}

fn settled_status(plan: &PlanSession) -> PlanStatus {
    if !plan.published_issues.is_empty() {
        PlanStatus::Published
    } else if plan.is_ready_to_publish() {
        PlanStatus::Ready
    } else {
        PlanStatus::Drafting
    }
}

fn clean_opt(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn clean_labels(labels: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in labels {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !out.iter().any(|l: &String| l.eq_ignore_ascii_case(trimmed)) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn unique_sub_issue_id(candidate: String, used: &mut HashSet<String>) -> String {
    if !candidate.is_empty() && used.insert(candidate.clone()) {
        return candidate;
    }
    let mut n = 1usize;
    loop {
        let id = format!("S{n}");
        if used.insert(id.clone()) {
            return id;
        }
        n += 1;
    }
}

fn normalize_sub_issues(subs: Vec<PlanSubIssue>) -> Vec<PlanSubIssue> {
    let mut used = HashSet::new();
    subs.into_iter()
        .filter_map(|mut sub| {
            sub.title = sub.title.trim().to_owned();
            if sub.title.is_empty() {
                return None;
            }
            sub.id = unique_sub_issue_id(sub.id.trim().to_owned(), &mut used);
            sub.summary = sub.summary.trim().to_owned();
            sub.labels = clean_labels(sub.labels);
            sub.steps = sub
                .steps
                .into_iter()
                .filter_map(|step| {
                    let change = step.change.trim().to_owned();
                    if change.is_empty() {
                        return None;
                    }
                    Some(PlanStep {
                        path: clean_opt(step.path),
                        change,
                    })
                })
                .collect();
            Some(sub)
        })
        .collect()
}

/// Preserves previously recorded GitHub issue links on matching sub-issue IDs when a Planner
/// turn regenerates `subIssues`.
fn merge_sub_issues(existing: &[PlanSubIssue], incoming: Vec<PlanSubIssue>) -> Vec<PlanSubIssue> {
    let mut merged = normalize_sub_issues(incoming);
    for sub in &mut merged {
        if let Some(prev) = existing.iter().find(|e| e.id == sub.id) {
            if sub.issue_number.is_none() {
                sub.issue_number = prev.issue_number;
            }
            if sub.issue_url.is_none() {
                sub.issue_url.clone_from(&prev.issue_url);
            }
        }
    }
    merged
}

fn prune_plans(plans: &mut Vec<PlanSession>) {
    if plans.len() <= MAX_PLANS {
        return;
    }
    plans.sort_by(|a, b| {
        b.active_run_id
            .is_some()
            .cmp(&a.active_run_id.is_some())
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    plans.truncate(MAX_PLANS);
}

/// Extracted parts of one Planner turn reply.
#[derive(Debug, Default)]
pub(crate) struct ParsedPlanReply {
    pub(crate) prose: String,
    pub(crate) document: Option<PlanDocument>,
    pub(crate) sub_issues: Option<Vec<PlanSubIssue>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPlanBundle {
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    approach: String,
    #[serde(default)]
    steps: Vec<RawPlanStep>,
    #[serde(default)]
    invariants: Vec<String>,
    #[serde(default)]
    risks: Vec<String>,
    #[serde(default)]
    tests: Vec<String>,
    #[serde(default)]
    sub_issues: Option<Vec<RawSubIssue>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawPlanStep {
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    change: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSubIssue {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    steps: Vec<RawPlanStep>,
    #[serde(default)]
    labels: Vec<String>,
    #[serde(default)]
    depends_on: Vec<String>,
}

fn parse_raw_steps(steps: Vec<RawPlanStep>) -> Vec<PlanStep> {
    steps
        .into_iter()
        .filter_map(|step| {
            let change = step.change.trim().to_owned();
            if change.is_empty() {
                return None;
            }
            Some(PlanStep {
                path: clean_opt(step.path),
                change,
            })
        })
        .collect()
}

fn parse_raw_sub_issues(raw_subs: Vec<RawSubIssue>) -> Vec<PlanSubIssue> {
    let mut used = HashSet::new();
    raw_subs
        .into_iter()
        .filter_map(|s| {
            let title = s.title.trim().to_owned();
            if title.is_empty() {
                return None;
            }
            let raw_id = s.id.map_or_default(|v| v.trim().to_owned());
            let id = unique_sub_issue_id(raw_id, &mut used);
            Some(PlanSubIssue {
                id,
                title,
                summary: s.summary.trim().to_owned(),
                steps: parse_raw_steps(s.steps),
                labels: clean_labels(s.labels),
                depends_on: s
                    .depends_on
                    .into_iter()
                    .map(|d| d.trim().to_owned())
                    .filter(|d| !d.is_empty())
                    .collect(),
                included: true,
                issue_number: None,
                issue_url: None,
            })
        })
        .collect()
}

/// Removes only the exact byte range of a parsed JSON fence from `reply`, preserving surrounding
/// prose (and never stripping example code blocks when no structured plan JSON was parsed).
fn strip_span(reply: &str, span: std::ops::Range<usize>) -> String {
    let before = reply[..span.start].trim_end();
    let after = reply[span.end..].trim_start();
    match (before.is_empty(), after.is_empty()) {
        (true, true) => String::new(),
        (false, true) => before.to_owned(),
        (true, false) => after.to_owned(),
        (false, false) => format!("{before}\n\n{after}"),
    }
}

/// Wrapper around [`RawPlanBundle`] whose [`Deserialize`] rejects empty/unrelated JSON objects
/// (`Category::Data`), so [`crate::review::last_json_block_and_span`] skips example snippets and
/// keeps scanning backwards for a real structured plan fence.
struct ValidPlanBundle(RawPlanBundle);

impl<'de> Deserialize<'de> for ValidPlanBundle {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let bundle = RawPlanBundle::deserialize(deserializer)?;
        let has_summary = bundle
            .summary
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_subs = bundle
            .sub_issues
            .as_ref()
            .is_some_and(|subs| subs.iter().any(|s| !s.title.trim().is_empty()));
        if !has_summary && !has_subs {
            return Err(serde::de::Error::custom(
                "JSON object has neither summary nor subIssues",
            ));
        }
        Ok(Self(bundle))
    }
}

/// Parses an interactive Planner reply: extracts any structured [`PlanDocument`] and optional
/// `subIssues` from the final JSON fence, while preserving the conversational explanation.
pub(crate) fn parse_plan_turn_reply(reply: &str) -> ParsedPlanReply {
    let mut out = ParsedPlanReply {
        prose: reply.trim().to_owned(),
        document: None,
        sub_issues: None,
    };

    if let Ok((ValidPlanBundle(bundle), span)) =
        crate::review::last_json_block_and_span::<ValidPlanBundle>(reply)
    {
        out.prose = strip_span(reply, span);
        if let Some(summary) = bundle
            .summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let clean_list = |items: Vec<String>| -> Vec<String> {
                items
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect()
            };
            out.document = Some(PlanDocument {
                summary: summary.to_owned(),
                approach: bundle.approach.trim().to_owned(),
                steps: parse_raw_steps(bundle.steps),
                invariants: clean_list(bundle.invariants),
                risks: clean_list(bundle.risks),
                tests: clean_list(bundle.tests),
            });
        }
        if let Some(raw_subs) = bundle.sub_issues {
            let subs = parse_raw_sub_issues(raw_subs);
            if !subs.is_empty() {
                out.sub_issues = Some(subs);
            }
        }
    } else if let Ok(doc) = parse_plan(reply) {
        out.document = Some(doc);
    }

    if out.prose.is_empty() {
        out.prose = out.document.as_ref().map_or_else(
            || reply.trim().to_owned(),
            |d| format!("Updated the plan: {}", d.summary),
        );
    }
    out
}

fn push_line(out: &mut String, args: std::fmt::Arguments<'_>) {
    out.write_fmt(args)
        .expect("writing to String is infallible");
    out.push('\n');
}

fn append_plan_context(out: &mut String, plan: &PlanSession, memories: &[HubMemoryHit]) {
    push_line(out, format_args!("## Planning Session: {}", plan.title));
    push_line(out, format_args!("Repository: `{}`", plan.repo_name));
    if let Some(src) = &plan.source_issue {
        push_line(
            out,
            format_args!("Linked GitHub Issue: #{} ({})", src.number, src.title),
        );
    }
    if !plan.goal.is_empty() {
        out.push_str("\n### Goal / Context\n");
        out.push_str(&plan.goal);
        out.push('\n');
    }
    if !memories.is_empty() {
        out.push_str("\n### Team Memory (hippius-mem)\n");
        for hit in memories.iter().take(6) {
            let kind = hit.kind.as_deref().unwrap_or("memory");
            push_line(out, format_args!("- [{kind}] {}", hit.summary));
        }
    }
    if let Some(doc) = &plan.document {
        out.push_str("\n### Current Plan Document\n```json\n");
        if let Ok(json) = serde_json::to_string_pretty(doc) {
            out.push_str(&json);
        }
        out.push_str("\n```\n");
    }
    if !plan.sub_issues.is_empty() {
        out.push_str("\n### Current Sub-Issues Breakdown\n```json\n");
        if let Ok(json) = serde_json::to_string_pretty(&plan.sub_issues) {
            out.push_str(&json);
        }
        out.push_str("\n```\n");
    }
    if let Some(judge) = &plan.judge {
        out.push_str("\n### Latest Plan Judge Critique\n");
        push_line(out, format_args!("Verdict: {}", judge.verdict));
        if !judge.critique.is_empty() {
            push_line(out, format_args!("{}", judge.critique));
        }
        for prop in &judge.proposals {
            let accepted = plan.accepted_proposals.contains(&prop.id);
            push_line(
                out,
                format_args!(
                    "- [{}] {} ({}): {} — {}",
                    if accepted { "selected" } else { "unselected" },
                    prop.id,
                    prop.priority,
                    prop.title,
                    prop.detail
                ),
            );
        }
    }
    if !plan.turns.is_empty() {
        out.push_str("\n### Recent Conversation\n");
        let start = plan.turns.len().saturating_sub(6);
        for turn in &plan.turns[start..] {
            match turn.role {
                PlanTurnRole::User => push_line(out, format_args!("**Engineer**: {}", turn.prompt)),
                PlanTurnRole::Planner => {
                    push_line(out, format_args!("**Planner**: {}", turn.reply));
                }
                PlanTurnRole::Judge => {
                    push_line(out, format_args!("**Plan Judge**: {}", turn.reply));
                }
            }
        }
    }
}

fn append_repo_files(out: &mut String, repo_files: &[String]) {
    const MAX_FILES: usize = 250;
    if repo_files.is_empty() {
        return;
    }
    out.push_str("\n### Repository Files\n");
    for path in repo_files.iter().take(MAX_FILES) {
        push_line(out, format_args!("- `{path}`"));
    }
    if repo_files.len() > MAX_FILES {
        push_line(
            out,
            format_args!(
                "- *(and {} more files — use your file-read or search tools to inspect them)*",
                repo_files.len() - MAX_FILES
            ),
        );
    }
}

/// Builds the read-only Planner prompt for one interactive turn inside Planning Mode.
pub(crate) fn planning_turn_prompt(
    plan: &PlanSession,
    user_message: &str,
    memories: &[HubMemoryHit],
    repo_files: &[String],
    split_requested: bool,
) -> String {
    let mut out = String::new();
    out.push_str(
        "You are a senior software architect in Postil's interactive **Planning Mode**.\n\
         You are in a strictly READ-ONLY workspace — inspect real files in the repository to ground\n\
         every file path, symbol, invariant, and test before replying, and NEVER edit files.\n\n\
         CRITICAL READ-ONLY TOOL RULE: Shell/terminal execution commands (`ls`, `find`, `grep`,\n\
         `bash`, etc.) are DISABLED in this read-only session and will be automatically rejected.\n\
         NEVER invoke shell execution tools. Use ONLY your built-in file-read and search tools on\n\
         the repository paths listed below.\n\n",
    );
    append_plan_context(&mut out, plan, memories);
    append_repo_files(&mut out, repo_files);

    out.push_str("\n### Engineer Request\n");
    out.push_str(user_message.trim());
    out.push('\n');

    out.push_str(
        "\n### Response Format\n\
         1. Write a clear, concise architectural response in Markdown (you may use GitHub alerts\n\
            like `> [!IMPORTANT]` or `> [!WARNING]` for critical tradeoffs or questions).\n\
         2. End your reply with a single fenced ```json block containing the complete updated\n\
            plan document using this exact schema:\n\
         ```json\n\
         {\n\
           \"summary\": \"One-paragraph executive summary of the plan\",\n\
           \"approach\": \"Architectural approach and key design decisions\",\n\
           \"steps\": [\n\
             { \"path\": \"path/to/file.rs\", \"change\": \"Concrete change to make\" }\n\
           ],\n\
           \"invariants\": [\"Invariant or compatibility constraint that must hold\"],\n\
           \"risks\": [\"Key risk or edge case and mitigation\"],\n\
           \"tests\": [\"Concrete unit / E2E tests to add or run\"]\n",
    );
    if split_requested || !plan.sub_issues.is_empty() {
        out.push_str(
            "  ,\"subIssues\": [\n\
               {\n\
                 \"id\": \"S1\",\n\
                 \"title\": \"Focused issue title\",\n\
                 \"summary\": \"Clear scope for this sub-issue\",\n\
                 \"steps\": [{ \"path\": \"path/to/file\", \"change\": \"Specific change\" }],\n\
                 \"labels\": [],\n\
                 \"dependsOn\": []\n\
               }\n\
             ]\n",
        );
    }
    out.push_str("}\n```\n");
    if split_requested {
        out.push_str(
            "\nMake sure `subIssues` breaks this plan into clean, independently shippable PR-sized issues.\n",
        );
    }
    out
}

/// Builds the 2nd-model Plan Judge prompt for a planning session.
pub(crate) fn planning_judge_prompt(plan: &PlanSession, repo_files: &[String]) -> Result<String> {
    let doc = plan.document.as_ref().ok_or_else(|| {
        Error::BadRequest("draft a plan first before requesting a Plan Judge critique".to_owned())
    })?;
    let mut out = String::new();
    out.push_str(
        "You are an independent **Plan Judge** reviewing an architectural plan in Postil.\n\
         Inspect the real repository read-only to verify file paths, assumptions, edge cases,\n\
         and missing invariants. Never edit files.\n\n\
         CRITICAL READ-ONLY TOOL RULE: Shell/terminal execution commands (`ls`, `find`, `grep`,\n\
         `bash`, etc.) are DISABLED in this read-only session and will be automatically rejected.\n\
         NEVER invoke shell execution tools. Use ONLY your built-in file-read and search tools on\n\
         the repository paths listed below.\n\n",
    );
    push_line(&mut out, format_args!("## Plan: {}", plan.title));
    if !plan.goal.is_empty() {
        push_line(&mut out, format_args!("Goal:\n{}\n", plan.goal));
    }
    append_repo_files(&mut out, repo_files);
    out.push_str("\n### Proposed Plan Document\n```json\n");
    if let Ok(json) = serde_json::to_string_pretty(doc) {
        out.push_str(&json);
    }
    out.push_str(
        "\n```\n\n\
         End your response with a single ```json block using this exact schema:\n\
         ```json\n\
         {\n\
           \"verdict\": \"approve\" | \"revise\",\n\
           \"critique\": \"Concise assessment of strengths, blind spots, and risks\",\n\
           \"proposals\": [\n\
             {\n\
               \"id\": \"P1\",\n\
               \"title\": \"Short concrete improvement\",\n\
               \"detail\": \"Specific actionable detail referencing real files/symbols\",\n\
               \"priority\": \"must\" | \"should\" | \"optional\"\n\
             }\n\
           ]\n\
         }\n\
         ```\n",
    );
    Ok(out)
}

/// Formats a finalized [`PlanDocument`] as clean GitHub-flavored Markdown (with GitHub alerts)
/// suitable for creating a GitHub issue or posting as a plan comment on an existing issue.
pub(crate) fn format_plan_as_issue_body(
    plan: &PlanSession,
    linked_children: &[(String, u64, String)],
) -> String {
    let mut out = String::new();
    if let Some(doc) = &plan.document {
        if !doc.summary.is_empty() {
            out.push_str("## Summary\n\n");
            out.push_str(&doc.summary);
            out.push_str("\n\n");
        }
        if !doc.approach.is_empty() {
            out.push_str("## Approach\n\n");
            out.push_str(&doc.approach);
            out.push_str("\n\n");
        }
        if !doc.steps.is_empty() {
            out.push_str("## Implementation Steps\n\n");
            for step in &doc.steps {
                if let Some(path) = &step.path {
                    push_line(&mut out, format_args!("- [ ] `{path}` — {}", step.change));
                } else {
                    push_line(&mut out, format_args!("- [ ] {}", step.change));
                }
            }
            out.push('\n');
        }
        if !doc.invariants.is_empty() {
            out.push_str("> [!IMPORTANT]\n> **Invariants & Constraints**\n");
            for inv in &doc.invariants {
                push_line(&mut out, format_args!("> - {inv}"));
            }
            out.push('\n');
        }
        if !doc.risks.is_empty() {
            out.push_str("> [!WARNING]\n> **Risks & Edge Cases**\n");
            for risk in &doc.risks {
                push_line(&mut out, format_args!("> - {risk}"));
            }
            out.push('\n');
        }
        if !doc.tests.is_empty() {
            out.push_str("## Verification & Tests\n\n");
            for test in &doc.tests {
                push_line(&mut out, format_args!("- [ ] {test}"));
            }
            out.push('\n');
        }
    } else if !plan.goal.is_empty() {
        out.push_str(&plan.goal);
        out.push_str("\n\n");
    }

    if !linked_children.is_empty() {
        out.push_str("## Sub-Issues\n\n");
        for (title, number, _url) in linked_children {
            push_line(&mut out, format_args!("- [ ] #{number} — {title}"));
        }
        out.push('\n');
    }

    out.trim_end().to_owned()
}

/// Formats one child [`PlanSubIssue`] as a GitHub issue body linking back to its parent issue.
pub(crate) fn format_sub_issue_body(
    parent_number: Option<u64>,
    parent_title: &str,
    sub: &PlanSubIssue,
) -> String {
    let mut out = String::new();
    if let Some(num) = parent_number {
        push_line(&mut out, format_args!("Part of #{num} ({parent_title})\n"));
    }
    if !sub.summary.is_empty() {
        out.push_str("## Scope\n\n");
        out.push_str(&sub.summary);
        out.push_str("\n\n");
    }
    if !sub.depends_on.is_empty() {
        push_line(
            &mut out,
            format_args!("**Depends on:** {}\n", sub.depends_on.join(", ")),
        );
    }
    if !sub.steps.is_empty() {
        out.push_str("## Steps\n\n");
        for step in &sub.steps {
            if let Some(path) = &step.path {
                push_line(&mut out, format_args!("- [ ] `{path}` — {}", step.change));
            } else {
                push_line(&mut out, format_args!("- [ ] {}", step.change));
            }
        }
        out.push('\n');
    }
    out.trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plan_and_sub_issues_from_conversational_reply() {
        let reply = "Here is the architectural plan after inspecting `src/site.rs`.\n\n\
            ```json\n\
            {\n\
              \"summary\": \"Add Planning Mode on the Hub\",\n\
              \"approach\": \"Reuse read-only Runner and PlanDocument\",\n\
              \"steps\": [{\"path\": \"src/plans.rs\", \"change\": \"Add PlanManager\"}],\n\
              \"invariants\": [\"Read-only exploration never edits files\"],\n\
              \"risks\": [\"Concurrent turns on same plan\"],\n\
              \"tests\": [\"Unit tests for persistence and parser\"],\n\
              \"subIssues\": [\n\
                {\"id\": \"S1\", \"title\": \"Backend plan storage\", \"summary\": \"Add plans.json\"}\n\
              ]\n\
            }\n\
            ```";
        let parsed = parse_plan_turn_reply(reply);
        assert!(parsed.prose.contains("inspecting `src/site.rs`"));
        assert!(!parsed.prose.contains("\"summary\""));
        let doc = parsed.document.expect("document parsed");
        assert_eq!(doc.summary, "Add Planning Mode on the Hub");
        assert_eq!(doc.steps.len(), 1);
        let subs = parsed.sub_issues.expect("sub issues parsed");
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].id, "S1");
        assert_eq!(subs[0].title, "Backend plan storage");
    }

    #[test]
    fn manager_persists_creates_updates_and_deduplicates_source_issue() {
        let tmp = std::env::temp_dir().join(format!("postil-plans-test-{}.json", now_secs()));
        drop(std::fs::remove_file(&tmp));
        let mgr = PlanManager::new(Some(tmp.clone()));
        let created = mgr
            .create(CreatePlanInput {
                repo_path: "/tmp/demo".to_owned(),
                repo_name: "demo".to_owned(),
                title: "Add planning mode".to_owned(),
                goal: "Plan before PR".to_owned(),
                labels: vec!["enhancement".to_owned(), "Enhancement".to_owned()],
                source_issue: Some(LinkedIssue {
                    number: 42,
                    title: "Add planning mode".to_owned(),
                    url: "https://github.com/org/demo/issues/42".to_owned(),
                    role: Some("source".to_owned()),
                }),
                agent: None,
                model: None,
            })
            .unwrap();
        assert_eq!(created.id, "P1");
        assert_eq!(created.labels, vec!["enhancement"]);

        // Re-creating for the same source issue returns the existing session.
        let dup = mgr
            .create(CreatePlanInput {
                repo_path: "/tmp/demo".to_owned(),
                repo_name: "demo".to_owned(),
                title: "Different title".to_owned(),
                goal: String::new(),
                labels: vec![],
                source_issue: Some(LinkedIssue {
                    number: 42,
                    title: "Add planning mode".to_owned(),
                    url: "https://github.com/org/demo/issues/42".to_owned(),
                    role: Some("source".to_owned()),
                }),
                agent: None,
                model: None,
            })
            .unwrap();
        assert_eq!(dup.id, "P1");

        // Reload from disk.
        let reloaded = PlanManager::new(Some(tmp.clone()));
        assert_eq!(reloaded.list().len(), 1);
        assert_eq!(reloaded.get("P1").unwrap().title, "Add planning mode");
        drop(std::fs::remove_file(&tmp));
    }

    #[test]
    fn formats_plan_as_github_issue_markdown_with_alerts_and_children() {
        let mgr = PlanManager::new(None);
        let mut plan = mgr
            .create(CreatePlanInput {
                repo_path: "/tmp/demo".to_owned(),
                repo_name: "demo".to_owned(),
                title: "Plan feature".to_owned(),
                goal: String::new(),
                labels: vec![],
                source_issue: None,
                agent: None,
                model: None,
            })
            .unwrap();
        plan.document = Some(PlanDocument {
            summary: "Build X cleanly.".to_owned(),
            approach: "Modular approach.".to_owned(),
            steps: vec![PlanStep {
                path: Some("src/x.rs".to_owned()),
                change: "Implement X".to_owned(),
            }],
            invariants: vec!["Never mutate on read".to_owned()],
            risks: vec!["Timeout on slow repos".to_owned()],
            tests: vec!["cargo test".to_owned()],
        });
        let md = format_plan_as_issue_body(
            &plan,
            &[(
                "Child 1".to_owned(),
                101,
                "https://github.com/org/demo/issues/101".to_owned(),
            )],
        );
        assert!(md.contains("## Summary"));
        assert!(md.contains("- [ ] `src/x.rs` — Implement X"));
        assert!(md.contains("> [!IMPORTANT]"));
        assert!(md.contains("> [!WARNING]"));
        assert!(md.contains("- [ ] #101 — Child 1"));
    }

    #[test]
    fn gates_publish_until_plan_is_complete_and_flags_empty_reply_errors() {
        let mgr = PlanManager::new(None);
        let plan = mgr
            .create(CreatePlanInput {
                repo_path: "/tmp/demo".to_owned(),
                repo_name: "demo".to_owned(),
                title: "Orchestrator".to_owned(),
                goal: "Single orchestrator".to_owned(),
                labels: vec![],
                source_issue: None,
                agent: None,
                model: None,
            })
            .unwrap();
        assert!(!plan.is_ready_to_publish());

        let prompt = planning_turn_prompt(
            &plan,
            "Draft plan",
            &[],
            &["src/run.rs".to_owned(), "src/site.rs".to_owned()],
            false,
        );
        assert!(prompt.contains("CRITICAL READ-ONLY TOOL RULE"));
        assert!(prompt.contains("- `src/run.rs`"));

        let tok = mgr.next_launch_token();
        mgr.begin_run(BeginPlanRun {
            id: &plan.id,
            role: PlanTurnRole::Planner,
            prompt: "Draft plan",
            run_id: tok.clone(),
            agent: Some("Antigravity"),
            model: None,
        })
        .unwrap();
        let (_, bound) = mgr.bind_active_run_id(&plan.id, &tok, "R1");
        assert!(bound);
        let after_empty = mgr
            .finish_run(FinishPlanRun {
                id: &plan.id,
                run_id: "R1",
                launch_token: &tok,
                role: PlanTurnRole::Planner,
                ok: true,
                reply: "   ",
                error: None,
                agent: Some("Antigravity".to_owned()),
                model: None,
            })
            .unwrap();
        assert!(after_empty.last_error.is_some());
        assert!(!after_empty.is_ready_to_publish());

        // Stale completion from an old run must not clobber a newer active run.
        let tok2 = mgr.next_launch_token();
        mgr.begin_run(BeginPlanRun {
            id: &plan.id,
            role: PlanTurnRole::Planner,
            prompt: "Second try",
            run_id: tok2.clone(),
            agent: Some("Antigravity"),
            model: None,
        })
        .unwrap();
        assert!(
            mgr.finish_run(FinishPlanRun {
                id: &plan.id,
                run_id: "R1",
                launch_token: &tok,
                role: PlanTurnRole::Planner,
                ok: true,
                reply: "stale reply",
                error: None,
                agent: None,
                model: None,
            })
            .is_none()
        );
        assert_eq!(mgr.get(&plan.id).unwrap().status, PlanStatus::Running);
        drop(mgr.take_active_run(&plan.id).unwrap());

        let updated = mgr
            .update(UpdatePlanPatch {
                id: plan.id.clone(),
                title: None,
                goal: None,
                labels: None,
                status: None,
                document: Some(Some(PlanDocument {
                    summary: "Build orchestrator.".to_owned(),
                    approach: "Use single coordinator.".to_owned(),
                    steps: vec![],
                    invariants: vec![],
                    risks: vec![],
                    tests: vec![],
                })),
                sub_issues: None,
                accepted_proposals: None,
                agent: None,
                model: None,
            })
            .unwrap();
        assert!(updated.is_ready_to_publish());
    }

    #[test]
    fn explicit_json_null_clears_optional_plan_fields() {
        let mgr = PlanManager::new(None);
        let plan = mgr
            .create(CreatePlanInput {
                repo_path: "/tmp/demo".to_owned(),
                repo_name: "demo".to_owned(),
                title: "Clearable".to_owned(),
                goal: String::new(),
                labels: vec![],
                source_issue: None,
                agent: Some("Claude".to_owned()),
                model: Some("opus".to_owned()),
            })
            .unwrap();
        mgr.update(UpdatePlanPatch {
            id: plan.id.clone(),
            title: None,
            goal: None,
            labels: None,
            status: None,
            document: Some(Some(PlanDocument {
                summary: "Has doc.".to_owned(),
                approach: "Approach.".to_owned(),
                steps: vec![],
                invariants: vec![],
                risks: vec![],
                tests: vec![],
            })),
            sub_issues: None,
            accepted_proposals: None,
            agent: None,
            model: None,
        })
        .unwrap();
        let clear_patch: UpdatePlanPatch = serde_json::from_str(&format!(
            "{{\"id\":\"{}\",\"document\":null,\"agent\":null,\"model\":null}}",
            plan.id
        ))
        .unwrap();
        assert_eq!(clear_patch.document, Some(None));
        assert_eq!(clear_patch.agent, Some(None));
        assert_eq!(clear_patch.model, Some(None));
        let cleared = mgr.update(clear_patch).unwrap();
        assert!(cleared.document.is_none());
        assert!(cleared.agent.is_none());
        assert!(cleared.model.is_none());
        assert!(!cleared.is_ready_to_publish());
        assert_eq!(cleared.status, PlanStatus::Drafting);
    }

    #[test]
    fn unrelated_trailing_json_does_not_shadow_plan_or_get_stripped() {
        let only_example = "Here is an example API response:\n\n```json\n{\"ok\": true}\n```";
        let parsed = parse_plan_turn_reply(only_example);
        assert!(parsed.document.is_none());
        assert!(parsed.sub_issues.is_none());
        assert!(
            parsed.prose.contains("\"ok\": true"),
            "unrelated example JSON must stay in prose"
        );

        let plan_then_example = "Plan updated.\n\n```json\n{\"summary\":\"Add auth\",\"approach\":\"JWT\"}\n```\n\nExample token:\n\n```json\n{\"sub\":\"123\"}\n```";
        let parsed2 = parse_plan_turn_reply(plan_then_example);
        assert_eq!(
            parsed2.document.as_ref().map(|d| d.summary.as_str()),
            Some("Add auth")
        );
        assert!(parsed2.prose.contains("\"sub\":\"123\""));
    }

    #[test]
    fn delete_blocked_during_publish_and_active_run_transitions_are_guarded() {
        let mgr = PlanManager::new(None);
        let plan = mgr
            .create(CreatePlanInput {
                repo_path: "/tmp/demo".to_owned(),
                repo_name: "demo".to_owned(),
                title: "Guarded".to_owned(),
                goal: String::new(),
                labels: vec![],
                source_issue: None,
                agent: None,
                model: None,
            })
            .unwrap();
        let guard = mgr.reserve_publish(&plan.id).unwrap();
        assert!(mgr.delete(&plan.id).is_err());
        drop(guard);

        let token = mgr.next_launch_token();
        mgr.begin_run(BeginPlanRun {
            id: &plan.id,
            role: PlanTurnRole::Planner,
            run_id: token.clone(),
            prompt: "draft",
            agent: None,
            model: None,
        })
        .unwrap();
        // Wrong expected token must not clobber active run.
        let kept = mgr
            .clear_active_run_if(&plan.id, "pending:wrong", Some("err".to_owned()))
            .unwrap();
        assert_eq!(kept.active_run_id.as_deref(), Some(token.as_str()));

        // Atomic take_active_run returns and clears the active run id.
        let (stopped, prev) = mgr.take_active_run(&plan.id).unwrap();
        assert_eq!(prev.as_deref(), Some(token.as_str()));
        assert!(stopped.active_run_id.is_none());
    }
}
