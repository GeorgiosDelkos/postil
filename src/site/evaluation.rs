//! The Hub's evaluations as the [`Site`] asks for them: with which agent, when an issue's is due,
//! and whether the agent's quota allows it. `hub/eval.rs` runs them.

use std::sync::Arc;

use super::Site;
use crate::agents;
use crate::effort::EffortJob;
use crate::error::{Error, Result};
use crate::settings::Settings;

impl Site {
    /// Resolves the first installed read-only agent for background Hub issue evaluation (`Fast`
    /// tier slots in order -> Analyzer -> Default), returning `None` when none is available or
    /// when the login-shell PATH scan has not finished yet.
    pub(super) fn issue_eval_agent(
        &self,
        settings: &Settings,
    ) -> Option<crate::agents::AgentChoice> {
        let path = self.agents.path()?;
        self.issue_eval_agent_on_path(settings, &path)
    }

    fn issue_eval_agent_on_path(
        &self,
        settings: &Settings,
        search_path: &std::ffi::OsStr,
    ) -> Option<crate::agents::AgentChoice> {
        let _ = self;
        settings
            .issue_evaluator_candidates()
            .into_iter()
            .find(|choice| agents::is_installed(choice, search_path))
            .map(|choice| settings.for_job(choice, EffortJob::Triage))
    }

    /// True when `agent_name`'s provider is currently over the configured quota pause threshold.
    fn issue_eval_over_quota(&self, settings: &Settings, agent_name: &str) -> bool {
        let threshold = f64::from(
            settings
                .autopilot()
                .quota_pause_threshold_percent
                .clamp(10, 100),
        );
        matches!(
            self.quotas.check_gate(&[agent_name], threshold),
            crate::usage::quota::QuotaGate::OverLimit { .. }
        )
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
        items.retain(|item| !crate::hub::eval::issue_has_pr_or_active_work(item));
        if items.is_empty() {
            return self.issue_eval.has_active();
        }

        let interval_secs = u64::from(settings.lanes().issue_eval_interval_hours) * 3600;

        self.issue_eval.enqueue_background_if_idle(
            &items,
            interval_secs,
            crate::hub::eval::EvalContext {
                agent,
                hub: self.hub.clone(),
                agents: self.agents.clone(),
                notify: Arc::clone(&self.signals.hub),
            },
        )
    }

    /// Resolves the agent for a forced manual **Re-evaluate** click, failing fast with
    /// [`Error::Closing`] during shutdown or [`Error::BadRequest`] when no enabled and installed
    /// agent is available.
    pub(super) fn require_forced_eval_agent(
        &self,
        settings: &Settings,
    ) -> Result<crate::agents::AgentChoice> {
        if self.is_closing() {
            return Err(Error::Closing("the window"));
        }
        let search_path = self.agents.wait();
        self.issue_eval_agent_on_path(settings, &search_path)
            .ok_or_else(|| {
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
        item: &crate::hub::HubItem,
        forced_agent: Option<crate::agents::AgentChoice>,
    ) -> bool {
        self.ask_issue_evaluation(item, forced_agent, true)
    }

    /// Asks for `item`'s evaluation as [`Self::request_issue_evaluation`] does; one that
    /// `evicts` nothing is refused while the urgent queue is full.
    pub(super) fn ask_issue_evaluation(
        &self,
        item: &crate::hub::HubItem,
        forced_agent: Option<crate::agents::AgentChoice>,
        evicts: bool,
    ) -> bool {
        if self.is_closing() {
            return false;
        }

        let force = forced_agent.is_some();
        let agent = if let Some(agent) = forced_agent {
            agent
        } else {
            if item.kind != crate::lane::WorkKind::Issue {
                return false;
            }

            let settings = self.current_settings();
            let Some(agent) = self.issue_eval_agent(&settings) else {
                return false;
            };
            if !settings.lanes().auto_triage || self.issue_eval_over_quota(&settings, &agent.name) {
                return false;
            }

            let interval_secs = u64::from(settings.lanes().issue_eval_interval_hours) * 3600;
            if !crate::hub::eval::is_evaluation_stale(item, interval_secs, crate::usage::now_secs())
            {
                return false;
            }

            agent
        };
        let ctx = crate::hub::eval::EvalContext {
            agent,
            hub: self.hub.clone(),
            agents: self.agents.clone(),
            notify: Arc::clone(&self.signals.hub),
        };

        if evicts {
            self.issue_eval.enqueue_urgent(item.clone(), ctx, force)
        } else {
            self.issue_eval.enqueue_urgent_if_room(item.clone(), ctx)
        }
    }
}
