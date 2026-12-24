//! The Hub's evaluations as the [`Site`] asks for them: with which agent, when an issue's is due,
//! and whether the agent's quota allows it. `hub/eval.rs` runs them.

use std::ffi::OsStr;
use std::sync::Arc;

use super::Site;
use crate::agents::{self, AgentChoice};
use crate::effort::EffortJob;
use crate::error::{Error, Result};
use crate::hub::HubItem;
use crate::hub::eval::{EvalContext, is_evaluation_stale, issue_has_pr_or_active_work};
use crate::lane::WorkKind;
use crate::settings::Settings;
use crate::usage::now_secs;
use crate::usage::quota::QuotaGate;

impl Site {
    /// Resolves the first installed read-only agent for background Hub issue evaluation (`Fast`
    /// tier slots in order -> Analyzer -> Default), returning `None` when none is available or
    /// when the login-shell PATH scan has not finished yet.
    pub(super) fn issue_eval_agent(&self, settings: &Settings) -> Option<AgentChoice> {
        let path = self.agents.path()?;
        evaluator_on_path(settings, &path)
    }

    /// True when `agent_name`'s provider is currently over the configured quota pause threshold.
    fn issue_eval_over_quota(&self, settings: &Settings, agent_name: &str) -> bool {
        let limit = settings.autopilot().quota_limit();
        matches!(
            self.quotas.check_gate(&[agent_name], limit),
            QuotaGate::OverLimit { .. }
        )
    }

    /// What an evaluation by `agent` runs with.
    fn eval_context(&self, agent: AgentChoice) -> EvalContext {
        EvalContext {
            agent,
            hub: self.hub.clone(),
            agents: self.agents.clone(),
            notify: Arc::clone(&self.signals.hub),
        }
    }

    /// Runs one tick of the background issue evaluator (independent of Autopilot on/off): picks
    /// the next stale open issue across selected repos when idle and below quota. Returns `true`
    /// while evaluations remain active or stale issues wait on cooldown so the scheduler re-checks.
    pub(super) fn tick_issue_evaluations(&self) -> bool {
        if self.is_closing() {
            return false;
        }

        let settings = self.current_settings();
        if !settings.lanes().auto_triage {
            return false;
        }

        // If startup PATH discovery is still in flight, keep the short Hub scheduler cadence so
        // open issues don't sleep for the full 5-minute sync interval before their first check.
        if self.agents.path().is_none() {
            return self.hub.has_open_issue_without_linked_pr();
        }

        let Some(agent) = self.issue_eval_agent(&settings) else {
            return false;
        };
        if self.issue_eval_over_quota(&settings, &agent.name) {
            return false;
        }

        let mut items = self.hub.open_issues_for_eval();
        self.attach_hub_pipelines(&mut items);
        items.retain(|item| !issue_has_pr_or_active_work(item));
        if items.is_empty() {
            return self.issue_eval.has_active();
        }

        self.issue_eval.enqueue_background_if_idle(
            &items,
            eval_interval_secs(&settings),
            self.eval_context(agent),
        )
    }

    /// Resolves the agent for a forced manual **Re-evaluate** click, failing fast with
    /// [`Error::Closing`] during shutdown or [`Error::BadRequest`] when no enabled and installed
    /// agent is available.
    pub(super) fn require_forced_eval_agent(&self, settings: &Settings) -> Result<AgentChoice> {
        if self.is_closing() {
            return Err(Error::Closing("the window"));
        }
        let search_path = self.agents.wait();
        evaluator_on_path(settings, &search_path).ok_or_else(|| {
            Error::BadRequest(
                "No enabled and installed AI agent is available to re-evaluate this item. \
                 Configure an agent in Settings → Agents."
                    .to_owned(),
            )
        })
    }

    /// Enqueues an urgent background AI evaluation for `item`.
    ///
    /// When `forced_agent` is `Some(agent)` (manual **Re-evaluate** click), enqueues immediately
    /// for both issues and pull requests and clears backoff. When `None` (automatic check on
    /// opening an issue), only stale open issues below quota are queued silently.
    pub(super) fn request_issue_evaluation(
        &self,
        item: &HubItem,
        forced_agent: Option<AgentChoice>,
    ) -> bool {
        self.ask_issue_evaluation(item, forced_agent, true)
    }

    /// Asks for `item`'s evaluation as [`Self::request_issue_evaluation`] does; one that
    /// `evicts` nothing is refused while the urgent queue is full.
    pub(super) fn ask_issue_evaluation(
        &self,
        item: &HubItem,
        forced_agent: Option<AgentChoice>,
        evicts: bool,
    ) -> bool {
        if self.is_closing() {
            return false;
        }

        let force = forced_agent.is_some();
        let agent = if let Some(agent) = forced_agent {
            agent
        } else {
            if item.kind != WorkKind::Issue {
                return false;
            }

            let settings = self.current_settings();
            let Some(agent) = self.issue_eval_agent(&settings) else {
                return false;
            };
            if !settings.lanes().auto_triage || self.issue_eval_over_quota(&settings, &agent.name) {
                return false;
            }

            if !is_evaluation_stale(item, eval_interval_secs(&settings), now_secs()) {
                return false;
            }

            agent
        };
        let ctx = self.eval_context(agent);

        if evicts {
            self.issue_eval.enqueue_urgent(item.clone(), ctx, force)
        } else {
            self.issue_eval.enqueue_urgent_if_room(item.clone(), ctx)
        }
    }
}

/// The first of the settings' evaluators whose program is on `search_path`.
fn evaluator_on_path(settings: &Settings, search_path: &OsStr) -> Option<AgentChoice> {
    settings
        .issue_evaluator_candidates()
        .into_iter()
        .find(|choice| agents::is_installed(choice, search_path))
        .map(|choice| settings.for_job(choice, EffortJob::Triage))
}

/// How old an issue's evaluation may be before the next one is due.
fn eval_interval_secs(settings: &Settings) -> u64 {
    u64::from(settings.lanes().issue_eval_interval_hours) * 3600
}
