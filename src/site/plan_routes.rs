//! HTTP handlers for Hub Planning Mode (`/api/plans*`).

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wry::http::{Method, StatusCode};

use crate::agents::{self, AgentChoice, BUILT_IN};
use crate::effort::{EffortChoice, EffortJob};
use crate::error::{Error, Result};
use crate::github::issue_talk::{AskedIssue, IssueTalk, POSTED_PLAN};
use crate::github::{self, NewIssue};
use crate::lane::{self, Lane, StageKind, WorkKind};
use crate::memory::{HubMemoryHit, HubRecallRequest};
use crate::plans::{
    BeginPlanRun, CreatePlanInput, FinishPlanRun, LinkedIssue, PlanLiveState, PlanSession,
    PlanSubIssue, PlanTurnRole, UpdatePlanPatch, export_plan_to_docs, format_plan_as_issue_body,
    format_sub_issue_body, planning_judge_prompt, planning_turn_prompt,
};
use crate::profile::PromptProfile;
use crate::repo::Repo;
use crate::run::{PlanRunEnd, PlanRunRequest};
use crate::settings::Settings;
use crate::site::Site;
use crate::site::http::{
    Reply, filled, json_or_error, not_allowed, not_found, on, parse_body, reply, to_json,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlanTurnRequest {
    id: String,
    prompt: String,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    split: bool,
}

/// What an agent of plan mode is chosen for.
#[derive(Clone, Copy)]
pub(super) enum PlanRole<'a> {
    Planner,
    /// The judge, another agent than `planner`, who wrote the plan, unless the settings choose one.
    Judge {
        planner: Option<&'a str>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlanJudgeRequest {
    id: String,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    model: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlanStopRequest {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlanExportRequest {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlanPublishRequest {
    id: String,
    /// When true and checked sub-issues exist, creates linked child issues + a parent tracking
    /// issue instead of a single issue.
    #[serde(default)]
    publish_sub_issues: bool,
    /// When true on a plan seeded from an existing issue, creates a new GitHub issue rather than
    /// commenting on the source issue.
    #[serde(default)]
    create_new: bool,
}

/// Who can plan here, for the page to show and offer.
#[derive(Debug, PartialEq, Eq, Serialize)]
struct PlannersView {
    /// The names of the agents that can start here: those turned on in the settings, then the
    /// ones found that are not.
    agents: Vec<String>,
    /// The names of the agents that plan without being picked, found or not.
    on: Vec<String>,
    /// The one that plans when none is picked, as [`Site::resolve_plan_agent`] has it; `None`
    /// when no agent is found.
    planner: Option<PlannerView>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
struct PlannerView {
    name: String,
    model: Option<String>,
}

/// Bundled parameters for [`Site::launch_plan_run`].
struct LaunchPlanRun<'a> {
    plan: PlanSession,
    runner: &'a Arc<crate::run::Runner>,
    choice: AgentChoice,
    role: PlanTurnRole,
    user_prompt: &'a str,
    split: bool,
    full_prompt: String,
    /// The commit whose files the prompt lists, for the run to start from; `None` when it
    /// could not be chosen, and the run's start says why.
    fork: Option<String>,
}

impl Site {
    pub(super) fn respond_plans(
        &self,
        path: &str,
        method: &Method,
        query: &str,
        body: &[u8],
    ) -> Reply {
        match path {
            "/api/plans" => match *method {
                Method::GET => reply(StatusCode::OK, "application/json", self.list_plans()),
                Method::POST => json_or_error(self.create_plan(body)),
                Method::DELETE => json_or_error(self.delete_plan(query)),
                _ => not_allowed("GET, POST, or DELETE ?id=<plan id>"),
            },
            "/api/plans/agents" => on(method, &Method::GET, "GET", || Ok(self.planners())),
            "/api/plans/update" => on(method, &Method::PUT, "PUT {\"id\": \"P1\", ...}", || {
                self.update_plan(body)
            }),
            "/api/plans/turn" => on(
                method,
                &Method::POST,
                "POST {\"id\": \"P1\", \"prompt\": \"...\"}",
                || self.start_plan_turn(body),
            ),
            "/api/plans/judge" => on(method, &Method::POST, "POST {\"id\": \"P1\"}", || {
                self.start_plan_judge(body)
            }),
            "/api/plans/stop" => on(method, &Method::POST, "POST {\"id\": \"P1\"}", || {
                self.stop_plan_run(body)
            }),
            "/api/plans/publish" => on(method, &Method::POST, "POST {\"id\": \"P1\"}", || {
                self.publish_plan(body)
            }),
            "/api/plans/export" => on(method, &Method::POST, "POST {\"id\": \"P1\"}", || {
                self.export_plan(body)
            }),
            _ => not_found(),
        }
    }

    /// The planning session `id`.
    fn plan(&self, id: &str) -> Result<PlanSession> {
        self.plans
            .get(id)
            .ok_or_else(|| Error::BadRequest(format!("no planning session {id}")))
    }

    fn hydrate_live(&self, mut plan: PlanSession) -> PlanSession {
        if let (Some(run_id), Some(role)) = (plan.active_run_id.as_deref(), plan.active_role)
            && has_run(run_id)
            && let Some(runner) = self.live_runner_at(Path::new(&plan.repo_path))
            && let Some((reply, activity)) = runner.plan_run_live(run_id)
        {
            plan.live = Some(PlanLiveState {
                run_id: run_id.to_owned(),
                role,
                reply,
                activity,
            });
        }
        plan
    }

    fn list_plans(&self) -> Vec<u8> {
        let plans: Vec<PlanSession> = self
            .plans
            .list()
            .into_iter()
            .map(|p| self.hydrate_live(p))
            .collect();
        let gh_available = matches!(
            self.agents.find_program("gh"),
            agents::ProgramLookup::Found(_)
        );
        to_json(&serde_json::json!({
            "plans": plans,
            "ghAvailable": gh_available,
        }))
    }

    fn refuse_if_source_issue_has_pr(
        &self,
        repo_path: &str,
        source_issue: Option<&LinkedIssue>,
        action: &str,
    ) -> Result<()> {
        source_issue.map_or(Ok(()), |issue| {
            self.refuse_if_issue_has_pr(repo_path, issue.number, action)
        })
    }

    fn create_plan(&self, body: &[u8]) -> Result<Vec<u8>> {
        let mut input: CreatePlanInput = parse_body(body, Error::BadRequest)?;
        let repo = Repo::open(Path::new(input.repo_path.trim()))?;
        input.repo_path = repo.root().to_string_lossy().into_owned();
        self.refuse_if_source_issue_has_pr(
            &input.repo_path,
            input.source_issue.as_ref(),
            "planning a new implementation",
        )?;
        if input.repo_name.trim().is_empty() {
            input.repo_name = repo.root().file_name().map_or_else(
                || input.repo_path.clone(),
                |n| n.to_string_lossy().into_owned(),
            );
        }

        let created = self.plans.create(input)?;

        (self.signals.hub)();

        Ok(to_json(&created))
    }

    fn update_plan(&self, body: &[u8]) -> Result<Vec<u8>> {
        let patch: UpdatePlanPatch = parse_body(body, Error::BadRequest)?;
        let updated = self.plans.update(patch)?;

        (self.signals.hub)();

        Ok(to_json(&self.hydrate_live(updated)))
    }

    fn delete_plan(&self, query: &str) -> Result<Vec<u8>> {
        let id = filled(query, "id", "<plan id>")?;
        self.plans.delete(&id)?;
        (self.signals.hub)();

        Ok(to_json(&serde_json::json!({ "ok": true, "id": id })))
    }

    /// The reply to `GET /api/plans/agents`; waits for the agent scan.
    fn planners(&self) -> Vec<u8> {
        let search_path = self.agents.wait();
        let installed = |choice: &AgentChoice| agents::is_installed(choice, &search_path);

        to_json(&planners_view(&self.current_settings(), &installed))
    }

    /// [`Site::resolve_plan_agent`] among the agents installed here; waits for the agent scan.
    pub(super) fn plan_agent(
        &self,
        settings: &Settings,
        agent: Option<&str>,
        model: Option<&str>,
        role: PlanRole<'_>,
    ) -> Result<AgentChoice> {
        let search_path = self.agents.wait();
        let installed = |choice: &AgentChoice| agents::is_installed(choice, &search_path);

        Self::resolve_plan_agent(settings, agent, model, role, &installed)
    }

    fn resolve_plan_agent(
        settings: &Settings,
        requested_agent: Option<&str>,
        requested_model: Option<&str>,
        role: PlanRole<'_>,
        installed: lane::Installed<'_>,
    ) -> Result<AgentChoice> {
        let req_agent = requested_agent.map(str::trim).filter(|s| !s.is_empty());
        let req_model = requested_model
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let settings = &settings.for_planning(req_agent, installed);
        if let Some(name) = req_agent {
            if !settings.is_enabled(name) {
                return Err(Error::BadRequest(format!(
                    "{name} was not found on this computer: pick another planner"
                )));
            }

            return settings.choice(name, req_model);
        }

        if settings.enabled_agent_names().is_empty() {
            return Err(Error::BadRequest(no_agent_found()));
        }

        let (chosen, target_kind, avoided) = match role {
            PlanRole::Planner => (settings.planner(), StageKind::Plan, None),
            PlanRole::Judge { planner } => (settings.plan_judge(), StageKind::PlanJudge, planner),
        };
        if let Some(chosen) = chosen {
            return settings.choice(&chosen.name, req_model.or(chosen.model));
        }

        // Prefer Hard Lane's Plan / PlanJudge tier resolution so planning gets Frontier models
        // and judging automatically picks a diverse 2nd model.
        if let Ok(stages) = lane::resolve_stages(settings, Lane::Hard, WorkKind::Issue, installed)
            && let Some(stage) = stages.iter().find(|s| s.kind == target_kind)
        {
            let mut choice = stage.choice.clone();
            if let Some(avoid) = avoided
                && choice.name == avoid
                && let Some(alt) = stages.iter().find(|s| s.choice.name != avoid)
            {
                choice = alt.choice.clone();
            }

            if let Some(m) = req_model {
                return settings.choice(&choice.name, Some(m));
            }

            return Ok(choice);
        }

        let choice = settings.default_agent()?;
        if let Some(m) = req_model {
            return settings.choice(&choice.name, Some(m));
        }

        Ok(choice)
    }

    /// Shared launch sequence for read-only Planner and Plan Judge runs using a unique pre-launch
    /// token so fast-exiting runs and concurrent Stops never race or wedge the session.
    fn launch_plan_run(&self, launch: LaunchPlanRun<'_>) -> Result<Vec<u8>> {
        let LaunchPlanRun {
            plan,
            runner,
            choice,
            role,
            user_prompt,
            split,
            full_prompt,
            fork,
        } = launch;

        let settings = self.current_settings();
        let agent_name = choice.name.clone();
        let model_name = choice.model.clone();
        let launch_token = self.plans.next_launch_token();

        self.plans.begin_run(BeginPlanRun {
            id: &plan.id,
            role,
            prompt: user_prompt,
            split,
            run_id: launch_token.clone(),
            agent: Some(&agent_name),
            model: model_name.as_deref(),
        })?;

        let plans_store = Arc::clone(&self.plans);
        let hub_signal = Arc::clone(&self.signals.hub);
        let plan_id = plan.id.clone();
        let cb_token = launch_token.clone();
        let cb_agent = Some(agent_name);
        let cb_model = model_name;
        let run_title = match role {
            PlanTurnRole::Judge => format!("Judge Plan {}: {}", plan.id, plan.title),
            PlanTurnRole::Planner | PlanTurnRole::User => {
                format!("Plan {}: {}", plan.id, plan.title)
            }
        };
        let launched = runner.start_plan_run(PlanRunRequest {
            agent: choice,
            plan_id: plan.id.clone(),
            title: run_title,
            prompt: full_prompt,
            memory: settings.team_memory(),
            fork,
            on_done: Box::new(move |end: PlanRunEnd| {
                if plans_store
                    .finish_run(FinishPlanRun {
                        id: &plan_id,
                        run_id: &end.run_id,
                        launch_token: &cb_token,
                        role,
                        ok: end.ok,
                        reply: &end.reply,
                        error: end.error,
                        agent: cb_agent,
                        model: cb_model,
                        effort: end.effort,
                    })
                    .is_some()
                {
                    (hub_signal)();
                }
            }),
        });

        match launched {
            Ok(run_id) => {
                let (updated, bound) =
                    self.plans
                        .bind_active_run_id(&plan.id, &launch_token, &run_id);
                if !bound {
                    // Stop arrived before binding completed: cancel the newly spawned orphan run.
                    drop(runner.cancel(&run_id));
                }

                (self.signals.hub)();
                Ok(to_json(&self.hydrate_live(updated.unwrap_or(plan))))
            }
            Err(error) => {
                self.plans
                    .clear_active_run_if(&plan.id, &launch_token, Some(error.to_string()));
                (self.signals.hub)();
                Err(error)
            }
        }
    }

    /// The team memories for `plan` and what is asked of it, `words`; none with memory off.
    fn plan_memories(
        &self,
        settings: &Settings,
        plan: &PlanSession,
        words: &str,
    ) -> Vec<HubMemoryHit> {
        if !self.uses_memory(settings) {
            return Vec::new();
        }

        self.memory
            .recall_for_hub_repo(&HubRecallRequest {
                repo_dir: Path::new(&plan.repo_path),
                repo_name: Some(&plan.repo_name),
                query: &format!("{} {words}", plan.title),
                limit: 6,
                wait_for_check: false,
            })
            .unwrap_or_default()
    }

    /// Refuses the Plan Judge for `plan` while it has no document to judge, or when its issue
    /// has a pull request already.
    fn check_judgeable(&self, plan: &PlanSession) -> Result<()> {
        self.refuse_if_source_issue_has_pr(
            &plan.repo_path,
            plan.source_issue.as_ref(),
            "running Plan Judge",
        )?;
        if plan.document.is_none() {
            return Err(Error::BadRequest(
                "draft a plan document before requesting a Plan Judge critique".to_owned(),
            ));
        }

        Ok(())
    }

    /// Whether the settings, which chose `plan`'s agent, choose again: it was turned off since,
    /// or, with none turned on, is no longer found (`standsFor`, ui/plan-agents.js).
    fn lets_go(&self, settings: &Settings, plan: &PlanSession) -> bool {
        let Some(agent) = plan.agent.as_deref().filter(|_| !plan.agent_picked) else {
            return false;
        };
        let search_path = self.agents.wait();
        let installed = |choice: &AgentChoice| agents::is_installed(choice, &search_path);

        !settings.for_planning(None, &installed).is_enabled(agent)
    }

    fn start_plan_turn(&self, body: &[u8]) -> Result<Vec<u8>> {
        let req: PlanTurnRequest = parse_body(body, Error::BadRequest)?;
        let prompt_text = req.prompt.trim();
        if prompt_text.is_empty() {
            return Err(Error::BadRequest("prompt cannot be empty".to_owned()));
        }

        let plan = self.plan(&req.id)?;
        self.refuse_if_source_issue_has_pr(
            &plan.repo_path,
            plan.source_issue.as_ref(),
            "running a planning turn",
        )?;

        let settings = self.current_settings();
        let req_agent = req
            .agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let same_agent = req_agent.is_none() || req_agent == plan.agent.as_deref();
        let is_let_go = same_agent && self.lets_go(&settings, &plan);
        let model_hint = req
            .model
            .as_deref()
            .or_else(|| same_agent.then_some(plan.model.as_deref()).flatten());

        let choice = self.plan_agent(
            &settings,
            req_agent.or(plan.agent.as_deref()).filter(|_| !is_let_go),
            model_hint.filter(|_| !is_let_go),
            PlanRole::Planner,
        )?;
        let choice = AgentChoice {
            effort: EffortChoice::picked_or(
                plan.effort.as_deref().filter(|_| same_agent && !is_let_go),
                settings.effort_word(EffortJob::Plan),
            ),
            ..choice
        };

        let runner = self.runner_for_repo(Path::new(&plan.repo_path))?;
        refuse_without_commit(&runner)?;

        let memories = self.plan_memories(&settings, &plan, prompt_text);
        let (fork, repo_files) = plan_base(&runner);

        let source = plan.source_issue.as_ref().map(|src| src.number);
        let talk = source.and_then(|number| talk_beside(&plan.id, &runner, number));

        // Re-read the session after slow repo/memory/git I/O so concurrent edits are reflected
        // in the prompt rather than overwritten with a stale pre-I/O snapshot.
        let plan = self.plan(&req.id)?;
        // From the Hub's own item, read now: an evaluation the issue has outgrown since the
        // session began is left out, and the page has no say in it.
        let evaluation = plan
            .source_issue
            .as_ref()
            .and_then(|src| {
                self.hub
                    .find_item(&plan.repo_path, WorkKind::Issue, src.number)
            })
            .as_ref()
            .and_then(crate::hub::eval::evaluation_note);
        let base_prompt = planning_turn_prompt(
            &plan,
            prompt_text,
            &crate::plans::TurnReference {
                memories: &memories,
                evaluation: evaluation.as_ref(),
                talk: talk.as_ref(),
                repo_files: &repo_files,
            },
            req.split,
            PromptProfile::of(&choice.name),
        );

        let full_prompt = with_guidance(&runner, &base_prompt, crate::standards::Role::Plan);

        self.launch_plan_run(LaunchPlanRun {
            plan,
            runner: &runner,
            choice,
            role: PlanTurnRole::Planner,
            user_prompt: prompt_text,
            split: req.split,
            full_prompt,
            fork,
        })
    }

    fn start_plan_judge(&self, body: &[u8]) -> Result<Vec<u8>> {
        let req: PlanJudgeRequest = parse_body(body, Error::BadRequest)?;
        let plan = self.plan(&req.id)?;
        self.check_judgeable(&plan)?;

        let settings = self.current_settings();
        let choice = self.plan_agent(
            &settings,
            req.agent.as_deref(),
            req.model.as_deref(),
            PlanRole::Judge {
                planner: plan.agent.as_deref(),
            },
        )?;
        let choice = settings.for_job(choice, EffortJob::Judge);

        let runner = self.runner_for_repo(Path::new(&plan.repo_path))?;
        refuse_without_commit(&runner)?;
        let memories = self.plan_memories(&settings, &plan, &plan.goal);
        let (fork, repo_files) = plan_base(&runner);
        let source = plan.source_issue.as_ref().map(|src| src.number);
        let talk = source.and_then(|number| talk_beside(&plan.id, &runner, number));
        let plan = self.plan(&req.id)?;
        self.check_judgeable(&plan)?;

        let base_judge_prompt = planning_judge_prompt(
            &plan,
            &crate::plans::TurnReference {
                memories: &memories,
                evaluation: None,
                talk: talk.as_ref(),
                repo_files: &repo_files,
            },
            PromptProfile::of(&choice.name),
        )?;
        let full_prompt = with_guidance(
            &runner,
            &base_judge_prompt,
            crate::standards::Role::PlanJudge,
        );

        self.launch_plan_run(LaunchPlanRun {
            plan,
            runner: &runner,
            choice,
            role: PlanTurnRole::Judge,
            user_prompt: "",
            split: false,
            full_prompt,
            fork,
        })
    }

    fn stop_plan_run(&self, body: &[u8]) -> Result<Vec<u8>> {
        let req: PlanStopRequest = parse_body(body, Error::BadRequest)?;
        let (updated, prev_run_id) = self.plans.take_active_run(&req.id)?;
        if let Some(run_id) = prev_run_id.as_deref()
            && has_run(run_id)
            && let Some(runner) = self.live_runner_at(Path::new(&updated.repo_path))
        {
            drop(runner.cancel(run_id));
        }

        (self.signals.hub)();

        Ok(to_json(&updated))
    }

    fn export_plan(&self, body: &[u8]) -> Result<Vec<u8>> {
        let req: PlanExportRequest = parse_body(body, Error::BadRequest)?;
        let plan = self.plan(&req.id)?;
        let repo = Repo::open(Path::new(&plan.repo_path))?;
        let repo_root_str = repo.root().to_string_lossy();
        let allowed = self.hub.is_monitored(&plan.repo_path)
            || self.hub.is_monitored(&repo_root_str)
            || self.live_runner_at(repo.root()).is_some();
        if !allowed {
            return Err(Error::BadRequest(format!(
                "repository {} is not open or monitored in Hub",
                plan.repo_path
            )));
        }

        let relative_path = export_plan_to_docs(repo.root(), &plan)?;

        Ok(to_json(&serde_json::json!({
            "path": relative_path,
        })))
    }

    fn publish_plan(&self, body: &[u8]) -> Result<Vec<u8>> {
        let req: PlanPublishRequest = parse_body(body, Error::BadRequest)?;
        let _publish_guard = self.plans.reserve_publish(&req.id)?;
        let plan = self.plan(&req.id)?;
        if plan.active_run_id.is_some() {
            return Err(Error::BadRequest(
                "wait for the active planning run to finish before publishing".to_owned(),
            ));
        }

        if !plan.is_ready_to_publish() {
            return Err(Error::BadRequest(
                "complete the plan (summary and approach or steps) before publishing or launching"
                    .to_owned(),
            ));
        }

        let settings = self.current_settings();
        let use_memory = self.uses_memory(&settings);

        if let Some(src) = &plan.source_issue
            && !req.create_new
            && !req.publish_sub_issues
        {
            self.refuse_if_source_issue_has_pr(
                &plan.repo_path,
                Some(src),
                "posting a plan comment",
            )?;

            return self.publish_plan_comment(&plan, src);
        }

        if req.publish_sub_issues {
            let has_included = plan.sub_issues.iter().any(|s| s.included);
            let has_parent = published_parent(&plan).is_some();

            let selected_subs: Vec<PlanSubIssue> = plan
                .sub_issues
                .iter()
                .filter(|s| s.included && s.issue_number.is_none())
                .cloned()
                .collect();
            if !selected_subs.is_empty() || (has_included && !has_parent) {
                return self.publish_plan_split(&plan, &selected_subs, use_memory);
            }

            if has_included {
                return Err(Error::BadRequest(
                    "all included sub-issues have already been published".to_owned(),
                ));
            }
        }

        self.publish_plan_single(&plan, use_memory)
    }

    fn publish_plan_comment(&self, plan: &PlanSession, src: &LinkedIssue) -> Result<Vec<u8>> {
        let (gh, search_path) = self.gh()?;
        let comment_body = format!(
            "{POSTED_PLAN}{} -->\n# Implementation Plan\n\n{}",
            plan.id,
            format_plan_as_issue_body(plan, &[])
        );
        github::comment_issue(
            &gh,
            Path::new(&plan.repo_path),
            &search_path,
            src.number,
            &comment_body,
        )?;

        let linked = LinkedIssue {
            number: src.number,
            title: src.title.clone(),
            url: src.url.clone(),
            role: Some("commented".to_owned()),
        };
        let updated = self
            .plans
            .record_published(&plan.id, vec![linked.clone()], &[])?;

        (self.signals.hub)();

        Ok(to_json(&serde_json::json!({
            "plan": updated,
            "issues": [linked],
            "mode": "comment",
        })))
    }

    fn ensure_split_parent(
        &self,
        plan: &PlanSession,
        all_children: &[(String, u64, String)],
        use_memory: bool,
        published: &mut Vec<LinkedIssue>,
    ) -> Result<u64> {
        if let Some(existing) = published_parent(plan) {
            return Ok(existing.number);
        }

        let initial_parent_body = format_plan_as_issue_body(plan, all_children);
        let parent = self.hub.create_issue(
            &plan.repo_path,
            &NewIssue {
                title: &plan.title,
                body: &initial_parent_body,
                labels: &plan.labels,
            },
            use_memory,
        )?;
        let parent_link = LinkedIssue {
            number: parent.number,
            title: parent.title,
            url: parent.url,
            role: Some("parent".to_owned()),
        };
        published.push(parent_link.clone());

        // Persist immediately so a partial failure mid-loop reuses this parent on retry.
        drop(
            self.plans
                .record_published(&plan.id, vec![parent_link], &[]),
        );

        Ok(parent.number)
    }

    fn sync_split_parent_body(
        &self,
        plan: &PlanSession,
        parent_number: u64,
        all_children: &[(String, u64, String)],
    ) -> Result<()> {
        if all_children.is_empty() {
            return Ok(());
        }

        let (gh, search_path) = self.gh()?;
        let body = format_plan_as_issue_body(plan, all_children);

        github::edit_issue_body(
            &gh,
            Path::new(&plan.repo_path),
            &search_path,
            parent_number,
            &body,
        )
    }

    fn publish_plan_split(
        &self,
        plan: &PlanSession,
        selected_subs: &[PlanSubIssue],
        use_memory: bool,
    ) -> Result<Vec<u8>> {
        // Seed with already-published included sub-issues so retries after partial failure still
        // include every child in the parent tracking issue checklist and resolve dependencies.
        let mut all_children: Vec<(String, u64, String)> = plan
            .sub_issues
            .iter()
            .filter_map(|sub| {
                let number = sub.included.then_some(sub.issue_number).flatten()?;
                Some((
                    sub.title.clone(),
                    number,
                    sub.issue_url.clone().unwrap_or_default(),
                ))
            })
            .collect();
        let mut resolved_deps: std::collections::HashMap<String, u64> = plan
            .sub_issues
            .iter()
            .filter_map(|sub| Some((sub.id.clone(), sub.issue_number?)))
            .collect();
        let mut sub_links: Vec<(String, u64, String)> = Vec::new();
        let mut published: Vec<LinkedIssue> = Vec::new();

        // Create the parent tracking issue first so every child links back (`Part of #<num>`),
        // then update the parent's body with the full child checklist once children exist.
        let parent_number =
            self.ensure_split_parent(plan, &all_children, use_memory, &mut published)?;

        for sub in &order_sub_issues_by_deps(selected_subs) {
            let child_body =
                format_sub_issue_body(Some(parent_number), &plan.title, sub, &resolved_deps);
            let child_labels = if sub.labels.is_empty() {
                &plan.labels
            } else {
                &sub.labels
            };
            let created = match self.hub.create_issue(
                &plan.repo_path,
                &NewIssue {
                    title: &sub.title,
                    body: &child_body,
                    labels: child_labels,
                },
                use_memory,
            ) {
                Ok(created) => created,
                Err(error) => {
                    if !published.is_empty() {
                        drop(self.sync_split_parent_body(plan, parent_number, &all_children));
                        (self.signals.hub)();
                    }

                    return Err(error);
                }
            };
            resolved_deps.insert(sub.id.clone(), created.number);
            all_children.push((sub.title.clone(), created.number, created.url.clone()));

            let made = (sub.id.clone(), created.number, created.url.clone());
            let child_link = LinkedIssue {
                number: created.number,
                title: created.title,
                url: created.url,
                role: Some("sub-issue".to_owned()),
            };
            sub_links.push(made.clone());
            published.push(child_link.clone());

            // Persist each created child link immediately so a partial failure mid-loop never
            // recreates duplicate GitHub issues on retry.
            drop(
                self.plans
                    .record_published(&plan.id, vec![child_link], &[made]),
            );
        }

        let parent_edit_err = self
            .sync_split_parent_body(plan, parent_number, &all_children)
            .err();

        let updated = self
            .plans
            .record_published(&plan.id, published.clone(), &sub_links)?;

        (self.signals.hub)();
        if let Some(error) = parent_edit_err {
            return Err(error);
        }

        Ok(to_json(&serde_json::json!({
            "plan": updated,
            "issues": published,
            "mode": "split",
        })))
    }

    fn publish_plan_single(&self, plan: &PlanSession, use_memory: bool) -> Result<Vec<u8>> {
        if published_parent(plan).is_some() {
            return Err(Error::BadRequest(
                "this planning session has already been published as a GitHub issue".to_owned(),
            ));
        }

        let issue_body = format_plan_as_issue_body(plan, &[]);
        let created = self.hub.create_issue(
            &plan.repo_path,
            &NewIssue {
                title: &plan.title,
                body: &issue_body,
                labels: &plan.labels,
            },
            use_memory,
        )?;
        let link = LinkedIssue {
            number: created.number,
            title: created.title,
            url: created.url,
            role: Some("issue".to_owned()),
        };
        let updated = self
            .plans
            .record_published(&plan.id, vec![link.clone()], &[])?;

        (self.signals.hub)();

        Ok(to_json(&serde_json::json!({
            "plan": updated,
            "issues": [link],
            "mode": "issue",
        })))
    }
}

/// Why nothing can plan, and what to do about it.
fn no_agent_found() -> String {
    let known: Vec<&str> = BUILT_IN.iter().map(|agent| agent.name).collect();

    format!(
        "no coding agent was found on this computer: install one ({}), or add yours in Settings",
        known.join(", ")
    )
}

fn planners_view(settings: &Settings, installed: lane::Installed<'_>) -> PlannersView {
    let all = settings.for_planning(None, installed);
    let mut agents: Vec<String> = all
        .enabled_agent_names()
        .iter()
        .filter(|name| all.choice(name, None).is_ok_and(|it| installed(&it)))
        .cloned()
        .collect();
    for name in settings.found_agents(installed) {
        if !agents.contains(&name) {
            agents.push(name);
        }
    }

    let planner = Site::resolve_plan_agent(settings, None, None, PlanRole::Planner, installed)
        .ok()
        .map(|choice| PlannerView {
            name: choice.name,
            model: choice.model,
        });

    PlannersView {
        agents,
        on: all.enabled_agent_names().to_vec(),
        planner,
    }
}

/// Whether `run_id` names a run: not the token a launch holds the session by until its run has a
/// number ([`crate::plans::PlanManager::next_launch_token`]).
fn has_run(run_id: &str) -> bool {
    run_id != "pending" && !run_id.starts_with("pending:")
}

/// The issue `plan` was published as: the one that holds it whole, or its sub-issues' parent.
fn published_parent(plan: &PlanSession) -> Option<&LinkedIssue> {
    plan.published_issues
        .iter()
        .find(|issue| matches!(issue.role.as_deref(), Some("issue" | "parent")))
}

/// `prompt` with the guidance the repository of `runner` gives `role`.
fn with_guidance(
    runner: &crate::run::Runner,
    prompt: &str,
    role: crate::standards::Role,
) -> String {
    let guidance = crate::standards::RepoGuidance::discover(runner.repo().root());
    crate::standards::attach_to_prompt(prompt, role, &guidance)
}

/// What was said on issue `number`, for an agent that has plan `id` itself.
fn talk_beside(id: &str, runner: &crate::run::Runner, number: u64) -> Option<IssueTalk> {
    runner.issue_talk(AskedIssue {
        number,
        without: Some(format!("{POSTED_PLAN}{id} -->")),
    })
}

/// Refuses a turn in a repository with no commit before the plan records it: the page offers to
/// make the first one and asks again, and the plan shows no planner that stopped.
fn refuse_without_commit(runner: &crate::run::Runner) -> Result<()> {
    runner.repo().head()?.map(drop).ok_or(Error::NoCommit)
}

/// The commit a plan's run starts from and the files its prompt lists
/// ([`crate::run::Runner::plan_base`]). When no commit can be chosen, none and the checkout's
/// files: the run's start, which chooses again, says why.
fn plan_base(runner: &crate::run::Runner) -> (Option<String>, Vec<String>) {
    match runner.plan_base() {
        Ok((fork, files)) => (Some(fork), files),
        Err(_) => (None, runner.repo().files().unwrap_or_default()),
    }
}

/// Topologically orders `subs` so dependencies appear before dependents when creating GitHub
/// sub-issues, falling back to input order for independent or cyclic entries.
fn order_sub_issues_by_deps(subs: &[PlanSubIssue]) -> Vec<PlanSubIssue> {
    struct DepOrder<'a> {
        subs: &'a [PlanSubIssue],
        by_id: std::collections::HashMap<&'a str, usize>,
        visited: Vec<bool>,
        active: Vec<bool>,
        ordered: Vec<PlanSubIssue>,
    }

    impl DepOrder<'_> {
        fn visit(&mut self, idx: usize) {
            if self.visited[idx] || self.active[idx] {
                return;
            }

            self.active[idx] = true;
            for dep in &self.subs[idx].depends_on {
                if let Some(&dep_idx) = self.by_id.get(dep.as_str()) {
                    self.visit(dep_idx);
                }
            }

            self.active[idx] = false;
            self.visited[idx] = true;
            self.ordered.push(self.subs[idx].clone());
        }
    }

    let mut state = DepOrder {
        subs,
        by_id: subs
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i))
            .collect(),
        visited: vec![false; subs.len()],
        active: vec![false; subs.len()],
        ordered: Vec::with_capacity(subs.len()),
    };
    for idx in 0..subs.len() {
        state.visit(idx);
    }

    state.ordered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::RawSettings;

    fn settings(json: serde_json::Value) -> Settings {
        let raw: RawSettings = serde_json::from_value(json).unwrap();

        Settings::try_from(raw).unwrap()
    }

    /// Who plans with `picked`, of the agents `here`: the name and the model, or the refusal.
    fn planner(settings: &Settings, picked: Option<&str>, here: &[&str]) -> (String, String) {
        let installed = |choice: &AgentChoice| here.contains(&choice.name.as_str());

        Site::resolve_plan_agent(settings, picked, None, PlanRole::Planner, &installed).map_or_else(
            |error| ("refused".to_owned(), error.to_string()),
            |choice| (choice.name, choice.model.unwrap_or_default()),
        )
    }

    /// The role of who judges a plan that `planner` wrote.
    fn judge_of(planner: &str) -> PlanRole<'_> {
        PlanRole::Judge {
            planner: Some(planner),
        }
    }

    fn slot(name: &str, model: &str) -> (String, String) {
        (name.to_owned(), model.to_owned())
    }

    #[test]
    fn with_no_agent_turned_on_the_ones_found_plan_and_judge() {
        let fresh = Settings::default();
        assert_eq!(planner(&fresh, None, &["Grok", "Codex"]), slot("Codex", ""));

        let installed = |choice: &AgentChoice| ["Grok", "Codex"].contains(&choice.name.as_str());
        let judge = Site::resolve_plan_agent(&fresh, None, None, judge_of("Codex"), &installed);
        assert_eq!(judge.unwrap().name, "Grok");

        let (_, refusal) = planner(&fresh, None, &[]);
        assert!(refusal.contains("install one (Claude, Codex"), "{refusal}");
    }

    #[test]
    fn the_settings_planner_plans_with_its_model_and_never_judges_its_own_plan() {
        let set = settings(serde_json::json!({
            "enabledAgents": ["Claude", "Grok"],
            "agent": { "name": "Claude" },
            "planner": { "name": "Grok", "model": "big" },
            "modelTiers": { "frontier": [{ "name": "Claude", "model": "opus" }] },
        }));
        let both = ["Claude", "Grok"];
        assert_eq!(planner(&set, None, &both), slot("Grok", "big"));
        assert_eq!(planner(&set, Some("Claude"), &both), slot("Claude", ""));

        // The one chosen is gone from this computer: the plan does not wait for it.
        assert_eq!(planner(&set, None, &["Claude"]), slot("Claude", "opus"));

        let installed = |_: &AgentChoice| true;
        let judge = Site::resolve_plan_agent(&set, None, None, judge_of("Grok"), &installed);
        assert_eq!(judge.unwrap().name, "Claude");
    }

    #[test]
    fn the_settings_judge_judges_even_the_planner_s_own_agent_and_never_plans() {
        let set = settings(serde_json::json!({
            "enabledAgents": ["Claude", "Grok"],
            "agent": { "name": "Claude" },
            "planJudge": { "name": "Grok", "model": "big" },
        }));
        let judge = |here: &[&str]| {
            let installed = |choice: &AgentChoice| here.contains(&choice.name.as_str());
            let choice = Site::resolve_plan_agent(&set, None, None, judge_of("Grok"), &installed);

            choice.unwrap()
        };
        let chosen = judge(&["Claude", "Grok"]);
        assert_eq!(
            (chosen.name, chosen.model),
            ("Grok".to_owned(), Some("big".to_owned()))
        );
        let unwritten = PlanRole::Judge { planner: None };
        let everyone = |_: &AgentChoice| true;
        let alone = Site::resolve_plan_agent(&set, None, None, unwritten, &everyone).unwrap();
        assert_eq!(alone.name, "Grok", "for a plan with no planner too");
        assert_eq!(judge(&["Claude"]).name, "Claude", "gone from this computer");
        assert_eq!(planner(&set, None, &["Claude", "Grok"]), slot("Claude", ""));
    }

    #[test]
    fn an_agent_found_but_not_turned_on_plans_only_when_picked() {
        let set = settings(serde_json::json!({
            "enabledAgents": ["Claude"],
            "agent": { "name": "Claude" },
        }));
        let here = ["Claude", "Grok"];
        assert_eq!(planner(&set, None, &here), slot("Claude", ""));
        assert_eq!(planner(&set, Some("Grok"), &here), slot("Grok", ""));

        let (_, refusal) = planner(&set, Some("Codex"), &here);
        assert!(refusal.contains("Codex was not found"), "{refusal}");

        // Claude is turned on but missing: no other agent is sent the code unasked.
        assert_eq!(planner(&set, None, &["Grok"]), slot("Claude", ""));

        let installed = |choice: &AgentChoice| here.contains(&choice.name.as_str());
        let view = planners_view(&set, &installed);
        assert_eq!(view.agents, here);
        assert_eq!(view.on, ["Claude"]);
        assert_eq!(view.planner.unwrap().name, "Claude");
    }
}
