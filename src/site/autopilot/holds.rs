//! What holds Autopilot's launches back beyond the room for them: the agents' quotas and the
//! space on the worktrees' disk.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use crate::autopilot::{self, AutopilotOutcome, AutopilotPlan};
use crate::error::error_chain;
use crate::hub::HubItem;
use crate::lane::{self, WorkKind};
use crate::settings::Settings;
use crate::site::Site;

impl Site {
    /// The agents that wrote pull request `number` of the repository at `repo_path` (at
    /// `url`), when Postil opened it there ([`crate::run::Runner::pr_authors`]): its review
    /// prefers others ([`lane::resolve_review_stages`]).
    fn pr_authors(
        &self,
        repo_path: &str,
        number: u64,
        url: &str,
    ) -> Vec<crate::agents::AgentChoice> {
        self.runner_for_repo(Path::new(repo_path))
            .map_or_else(|_| Vec::new(), |runner| runner.pr_authors(number, url))
    }

    pub(super) fn autopilot_quota_block(
        &self,
        item: &HubItem,
        plan: &AutopilotPlan,
        settings: &Settings,
    ) -> Option<(AutopilotOutcome, String)> {
        let stage_kind = if item.kind == WorkKind::PullRequest && plan.writable_pr {
            WorkKind::Issue
        } else {
            item.kind
        };
        let authors = if stage_kind == WorkKind::PullRequest {
            self.pr_authors(&item.repo_path, item.number, &item.url)
        } else {
            Vec::new()
        };

        let search_path = self.agents.wait();
        let installed =
            |choice: &crate::agents::AgentChoice| crate::agents::is_installed(choice, &search_path);
        let stages = match lane::resolve_review_stages(
            settings, plan.lane, stage_kind, &authors, &installed,
        ) {
            Ok(stages) => stages,
            Err(err) => {
                return Some((
                    AutopilotOutcome::Failed,
                    format!("Stage resolution failed: {}", error_chain(&err)),
                ));
            }
        };
        let agents: Vec<&str> = stages.iter().map(|s| s.agent.as_str()).collect();
        let threshold = settings.autopilot().quota_limit();
        let gate = self.quotas.check_gate(&agents, threshold);
        // Over the limit, the gate looks no further: what the other agents' quotas are is not
        // known from it.
        let checked_all = !matches!(gate, crate::usage::quota::QuotaGate::OverLimit { .. });
        let (holds, blocked) = match gate {
            crate::usage::quota::QuotaGate::Allowed => (Vec::new(), None),
            crate::usage::quota::QuotaGate::OverLimit {
                agent,
                used_percent,
            } => {
                let detail = format!("at {used_percent:.0}% (limit {threshold:.0}%)");
                let hold = autopilot::QuotaHold {
                    agent: agent.clone(),
                    unknown: false,
                    detail,
                    retry_at: None,
                    seen_at: 0,
                };

                let said = format!(
                    "Deferred: {agent} quota at {used_percent:.0}% (limit {threshold:.0}%)"
                );
                (vec![hold], Some(said))
            }
            crate::usage::quota::QuotaGate::NeedsRefresh(stale) => {
                if let Some(search_path) = self.agents.path() {
                    let stale_refs: Vec<&str> = stale.iter().map(String::as_str).collect();
                    drop(self.quotas.query(
                        &stale_refs,
                        &search_path,
                        crate::usage::quota::QuotaFetch::Cached,
                    ));
                }

                let holds = stale.iter().map(|agent| self.unknown_quota_hold(agent));
                let said = format!(
                    "Deferred: waiting for fresh quota check ({})",
                    stale.join(", ")
                );
                (holds.collect(), Some(said))
            }
        };
        // The agents this check let through are no hold any more; those it held are said in
        // the sheet, as a catch-up records no wait (#346).
        let fine: Vec<&str> = agents
            .iter()
            .copied()
            .filter(|name| checked_all && !holds.iter().any(|hold| hold.agent == *name))
            .collect();
        if self.autopilot.note_quota_holds(holds, &fine) {
            (self.signals.hub)();
        }

        blocked.map(|said| (AutopilotOutcome::DeferredQuota, said))
    }

    /// Why Autopilot does not start a pipeline's next stage with `agent`: its quota is past the
    /// limit that holds launches back. A launch's reading may be hours old by now, so with no fresh
    /// one it is asked for anew and waited for, up to `wait`; one still not known holds nothing.
    pub(in crate::site) fn stage_over_quota(&self, agent: &str, wait: Duration) -> Option<String> {
        use crate::usage::quota::{QuotaFetch, QuotaGate, QuotaStatus};

        let limit = self.current_settings().autopilot().quota_limit();

        if let QuotaGate::NeedsRefresh(stale) = self.quotas.check_gate(&[agent], limit) {
            let names: Vec<&str> = stale.iter().map(String::as_str).collect();
            let search_path = self.agents.wait();
            let deadline = Instant::now() + wait;
            let loading = || {
                let reports = self.quotas.query(&names, &search_path, QuotaFetch::Cached);
                reports
                    .values()
                    .any(|report| report.status == QuotaStatus::Loading)
            };
            while loading() && Instant::now() < deadline && !self.is_closing() {
                std::thread::sleep(Duration::from_millis(100));
            }
        }

        match self.quotas.check_gate(&[agent], limit) {
            QuotaGate::OverLimit { used_percent, .. } => Some(format!(
                "not started: {agent} has used {used_percent:.0}% of its quota, past Autopilot's \
                 limit of {limit:.0}%. Retry starts it all the same"
            )),
            QuotaGate::Allowed | QuotaGate::NeedsRefresh(_) => None,
        }
    }

    /// The disk's hold on a launch for `item`: `Some` while the worktrees' volume of its
    /// repository has less free than Postil keeps ([`crate::run::FLOOR`]), where a run started
    /// now would fail making its worktree (issue #368). The plan then waits, queued, and the
    /// sheet says why ([`autopilot::AutopilotManager::note_disk_hold`]); meanwhile a thread of
    /// its own frees the idle threads' build folders and worktrees, as a run would before it
    /// gave up, so that the queue's next retry may find room. Space that cannot be measured
    /// holds nothing, as it holds no run. The cleanup stops at its next step once Autopilot is
    /// paused or turned off, or the window closes ([`Self::autopilot_stopped`]): off means no
    /// further automated step (issue #372).
    pub(in crate::site) fn autopilot_disk_block(
        &self,
        item: &HubItem,
    ) -> Option<autopilot::DiskHold> {
        let runner = self.runner_for_repo(Path::new(&item.repo_path)).ok()?;
        let hold = runner
            .short_of_disk()
            .map(|free| autopilot::DiskHold::new(free, crate::run::FLOOR));
        if self.autopilot.note_disk_hold(&item.repo_path, hold.clone()) {
            (self.signals.hub)();
        }

        if hold.is_some() && !self.making_disk_room.swap(true, Ordering::SeqCst) {
            let busy = std::sync::Arc::clone(&self.making_disk_room);
            let make_room = move |stop: &dyn Fn() -> bool| {
                drop(crate::panics::catch(|| runner.make_room_on_disk(stop)));
                busy.store(false, Ordering::SeqCst);
            };

            // A site already gone stops it too.
            let site = self.self_weak.get().cloned();
            // A test sees what was freed when it asks next.
            if cfg!(test) {
                make_room(&|| self.autopilot_stopped());
            } else if std::thread::Builder::new()
                .name("autopilot-disk-room".to_owned())
                .spawn(move || {
                    make_room(&|| {
                        site.as_ref()
                            .and_then(std::sync::Weak::upgrade)
                            .is_none_or(|site| site.autopilot_stopped())
                    });
                })
                .is_err()
            {
                self.making_disk_room.store(false, Ordering::SeqCst);
            }
        }

        hold
    }

    /// Whether Autopilot takes no further step: the window closes, or Autopilot is turned off
    /// or paused, in this window or another.
    fn autopilot_stopped(&self) -> bool {
        self.is_closing()
            || !self.current_settings().autopilot().enabled
            || self.autopilot.is_paused()
    }

    /// The hold of agent `name`, whose quota is not known: why, as its last check left it,
    /// and when it is checked again after a failed one.
    pub(in crate::site) fn unknown_quota_hold(&self, name: &str) -> autopilot::QuotaHold {
        use crate::usage::quota::QuotaStatus;

        let report = self.quotas.cached(name);
        let failed = report
            .as_ref()
            .filter(|report| report.status == QuotaStatus::Error);
        let detail = match (&report, failed) {
            (_, Some(failed)) => format!(
                "its last check failed: {}",
                failed.message.as_deref().unwrap_or("no reason given")
            ),
            (Some(report), None) if report.status == QuotaStatus::Loading => {
                "its quota is being checked".to_owned()
            }
            (Some(report), None) if report.status == QuotaStatus::Unavailable => format!(
                "its quota could not be verified: {}",
                report.message.as_deref().unwrap_or("no reason given")
            ),
            _ => "no reading of it is recent enough to go by; it is being checked".to_owned(),
        };

        autopilot::QuotaHold {
            agent: name.to_owned(),
            unknown: true,
            detail,
            retry_at: failed.and_then(|failed| failed.retry_at),
            seen_at: 0,
        }
    }
}
