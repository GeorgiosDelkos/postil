//! One launch of Autopilot's: what keeps a plan from launching, or makes it wait, in the order
//! it is checked, and the pipeline started when nothing does.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::request::build_autopilot_request;
use crate::autopilot::{
    self, AutopilotOutcome, AutopilotPlan, AutopilotRecord, AutopilotRule, PendingAutopilot,
    ReviewWaits,
};
use crate::error::{Error, error_chain};
use crate::hub::HubItem;
use crate::lane::WorkKind;
use crate::settings::Settings;
use crate::site::Site;

/// The room left for Autopilot's launches over one batch of events or queued plans: each
/// launch takes its place in it.
pub(super) struct LaunchRoom {
    /// The most pipelines that run at once, over every repository.
    pub(super) max: usize,
    /// How many run now: those with an agent at work, not those that wait at their Plan Gate.
    pub(super) running: usize,
    /// The repositories with one running, which take no second.
    pub(super) running_repos: HashSet<PathBuf>,
}

impl LaunchRoom {
    /// Why a launch in the repository at `repo_root` waits for room, if it does: one already
    /// runs there, or as many as Autopilot runs at once run over every repository. Each is
    /// said as it is, so that the global limit is not taken for the per-repository one.
    pub(super) fn no_room_for(&self, repo_root: &Path) -> Option<String> {
        if self.running_repos.contains(repo_root) {
            return Some(
                "Deferred: a pipeline already runs in this repository (one at a time in each)"
                    .to_owned(),
            );
        }
        (self.running >= self.max).then(|| {
            format!(
                "Deferred: {}/{} pipelines run, the most Autopilot runs at once over every \
                 repository",
                self.running, self.max
            )
        })
    }
}

/// What keeps an issue's plan or implementation from launching, for its evaluation.
pub(super) enum IssueWaits {
    /// The evaluation names this older open issue as asking the same: not launched.
    AsADuplicateOf(u64),
    /// No evaluation of the issue as it is now, and one on its way: launched after it.
    ForItsEvaluation,
}

/// How a plan came to be launched, which says what becomes of one that waits.
#[derive(Clone, Copy)]
pub(super) enum Launch<'a> {
    /// An event's, or an evaluated issue's: queued while it waits.
    Event,
    /// This plan of the queue, retried: queued again while it waits. It is taken out of the
    /// queue before its pipeline starts, and nothing launches when it was gone.
    Queued(&'a PendingAutopilot),
    /// A catch-up's: neither queued nor recorded while it waits.
    CatchUp,
}

/// The real path of the repository at `path`, by which the room and a catch-up's holds know it:
/// an item may name its repository by another path to it than the Hub's list does.
pub(super) fn real_root(path: &str) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.into())
}

impl Site {
    /// Records what came of `rule` on `item`, with no pipeline started; returns whether an
    /// entry was recorded ([`autopilot::AutopilotManager::record`]).
    pub(super) fn record_autopilot(
        &self,
        item: &HubItem,
        rule: AutopilotRule,
        outcome: AutopilotOutcome,
        detail: String,
    ) -> bool {
        self.autopilot.record(
            item,
            AutopilotRecord {
                rule,
                outcome,
                detail,
                pipeline_id: None,
            },
        )
    }

    /// Queues `plan` on `item`, which waits, and records why; returns whether the page has
    /// anything new to show: an entry recorded, or a plan the full queue dropped for this one.
    fn defer_autopilot(
        &self,
        item: &HubItem,
        plan: &AutopilotPlan,
        outcome: AutopilotOutcome,
        detail: String,
    ) -> bool {
        let dropped = self.autopilot.enqueue_pending(item.clone(), plan.clone());

        self.record_autopilot(item, plan.rule, outcome, detail) || dropped
    }

    /// The signed-in `gh` user on `item`'s host, as last read.
    pub(super) fn known_gh_user_of(&self, item: &HubItem) -> Option<String> {
        crate::github::url_host(&item.url).and_then(|host| self.autopilot.known_gh_user(host))
    }

    /// Whether pull request `item` was reviewed at the commit it is at already, or is being
    /// reviewed, so that marking a reviewed draft ready reviews it again only once a new commit
    /// comes: as the repository's review pipelines at that commit, started here or in another
    /// window, and those completed there since cleared, say
    /// ([`crate::run::Runner::reviewed_at_head`]: one that failed or was stopped reviewed
    /// nothing). Only when the repository cannot be opened, as Autopilot's history says
    /// ([`autopilot::AutopilotManager::has_reviewed_head`]).
    fn reviewed_at_head(&self, item: &HubItem) -> bool {
        let Some(head) = item.head_oid.as_deref() else {
            return false;
        };
        match self.runner_for_repo(Path::new(&item.repo_path)) {
            Ok(runner) => runner.reviewed_at_head(item.number, head),
            Err(_) => self.autopilot.has_reviewed_head(item),
        }
    }

    /// The room for the launches of one batch, as the pipelines stand now. It is read anew
    /// for each batch and never kept: a plan the engineer approves at its gate starts running
    /// whatever Autopilot launched meanwhile, and the next batch then finds its repository
    /// taken, by two when Autopilot launched there too, and waits.
    pub(super) fn launch_room(&self, ap: &crate::settings::AutopilotSettings) -> LaunchRoom {
        let (running, running_repos) = self.running_pipeline_counts();
        LaunchRoom {
            max: ap.max_pipelines(),
            running,
            running_repos,
        }
    }

    /// The item whose plan waits at its Plan Gate in `item`'s repository, when `plan` would stop
    /// at its own there: the engineer reads one at a time, and a repository with twenty urgent
    /// issues would otherwise be planned twenty times over before the first is read. Anything
    /// else launches there. The plan of an item closed since holds nothing: the Hub does not
    /// list it, so nobody would answer it. The repository's runner is asked, made when
    /// none is live, as after a restart: a plan that waits outlasts the window that started it.
    pub(super) fn waits_for_a_gate(&self, item: &HubItem, plan: &AutopilotPlan) -> Option<u64> {
        if !plan.human_gate {
            return None;
        }

        self.runner_for_repo(Path::new(&item.repo_path))
            .ok()?
            .items_at_gate()
            .into_iter()
            .find(|&(kind, number)| !self.hub.is_gone(&item.repo_path, kind, number))
            .map(|(_, number)| number)
    }

    /// Whether a launch on `item` has no commit to start from: an issue's, in a repository with
    /// none. Postil makes no commit on its own, so it waits until the engineer has one made. A
    /// `HEAD` that cannot be read holds nothing: the start says why.
    pub(super) fn lacks_first_commit(&self, item: &HubItem) -> bool {
        item.kind == WorkKind::Issue
            && self
                .runner_for_repo(Path::new(&item.repo_path))
                .is_ok_and(|runner| matches!(runner.repo().head(), Ok(None)))
    }

    /// The skip to record when `plan` should not launch because `item` already exhausted its
    /// retries, is an issue that already has an open pull request, or is a pull
    /// request reviewed at its commit already ([`Self::reviewed_at_head`]).
    pub(super) fn autopilot_skip_reason(
        &self,
        item: &HubItem,
        plan: &AutopilotPlan,
    ) -> Option<(AutopilotOutcome, String)> {
        if let Some(why) = self.autopilot.out_of_tries(item, plan.rule) {
            return Some((AutopilotOutcome::SkippedOutOfTries, why));
        }

        if plan.rule == AutopilotRule::ReviewPr && self.reviewed_at_head(item) {
            let why = format!(
                "Skipped: PR #{} was reviewed at this commit already",
                item.number
            );

            return Some((AutopilotOutcome::SkippedDuplicate, why));
        }

        if item.kind == WorkKind::Issue
            && let Some(pr) = self.open_pr_for_issue(&item.repo_path, item.number)
        {
            let why = format!(
                "Skipped: issue #{} already has {} {}",
                item.number,
                pr.label,
                pr.verb()
            );

            return Some((AutopilotOutcome::SkippedDuplicate, why));
        }

        None
    }

    /// Whether a review of `item` waits while the CI-fix rule is on
    /// ([`autopilot::review_waits`]): for a fix of its failing checks queued here or under way
    /// in its repository, or for the checks that just started at its commit. The signed-in
    /// user is as last read, asked of `gh` before Autopilot's lock. A pull request out of CI
    /// fixes gets none, so its review does not wait for its checks.
    ///
    /// The wait for the checks ends [`autopilot::CHECKS_HOLD_SECS`] after `since`, when
    /// given, else after it was first recorded.
    pub(super) fn review_waits(
        &self,
        item: &HubItem,
        ap: &crate::settings::AutopilotSettings,
        since: Option<u64>,
    ) -> Option<ReviewWaits> {
        if !ap.auto_fix_my_failing_ci || item.kind != WorkKind::PullRequest {
            return None;
        }

        let fix_coming = self.autopilot.is_pending(item, AutopilotRule::FixFailingCi)
            || self
                .runner_for_repo(Path::new(&item.repo_path))
                .is_ok_and(|runner| runner.ci_fix_under_way(item.number, item.head_oid.as_deref()));
        let context = autopilot::ReviewContext {
            fix_coming,
            settling: self.hub.is_settling(&item.repo_path, item.number),
            held_since: since.or_else(|| {
                self.autopilot.first_recorded(
                    item,
                    AutopilotRule::ReviewPr,
                    AutopilotOutcome::DeferredChecks,
                )
            }),
            now: crate::usage::now_secs(),
        };

        let me = self.known_gh_user_of(item);

        autopilot::review_waits(item, ap, me.as_deref(), context).filter(|waits| {
            *waits == ReviewWaits::ForTheFix
                || self
                    .autopilot
                    .out_of_tries(item, AutopilotRule::FixFailingCi)
                    .is_none()
        })
    }

    /// What keeps an issue's plan or implementation from launching for what the issue's
    /// evaluation says, or has yet to say, of duplicates; `None` for any other plan and when
    /// nothing does.
    ///
    /// An issue whose evaluation names an older issue that is open still is left to the
    /// engineer. One with no evaluation of what it is now waits for it, as long as one is on
    /// its way: asked for here, ahead of the background queue, which is refused when automatic
    /// triage is off, no agent can evaluate, the quota is spent, or the last try failed. The
    /// wait ends [`autopilot::EVALUATION_HOLD_SECS`] after it was first recorded, so an
    /// evaluation that never lands does not keep the issue from being worked on.
    ///
    /// Taken up as it stands since `since` (a catch-up's, an evaluated issue's), the wait ends
    /// [`autopilot::EVALUATION_HOLD_SECS`] after `since`, and the evaluation is asked for once,
    /// never pushing out of the urgent queue one the engineer or an event asked for: while the
    /// queue is full the issue waits to ask again.
    pub(super) fn issue_behind_evaluation(
        &self,
        item: &HubItem,
        plan: &AutopilotPlan,
        since: Option<u64>,
    ) -> Option<IssueWaits> {
        if item.kind != WorkKind::Issue
            || !matches!(
                plan.rule,
                AutopilotRule::ImplementEasyIssue | AutopilotRule::PlanIssue
            )
        {
            return None;
        }

        if let Some(older) = crate::hub::eval::duplicate_of(item)
            .filter(|&older| self.hub.is_open_issue(&item.repo_path, older))
        {
            return Some(IssueWaits::AsADuplicateOf(older));
        }

        if !crate::hub::eval::lacks_evaluation(item) {
            return None;
        }

        let held_since = since.or_else(|| {
            self.autopilot
                .first_recorded(item, plan.rule, AutopilotOutcome::DeferredEvaluation)
        });
        if autopilot::evaluation_hold_is_over(held_since, crate::usage::now_secs()) {
            return None;
        }

        if since.is_some() {
            return self
                .ask_evaluation_once(item)
                .then_some(IssueWaits::ForItsEvaluation);
        }

        self.request_issue_evaluation(item, None)
            .then_some(IssueWaits::ForItsEvaluation)
    }

    /// Records why `plan` does not launch on `item` now though nothing of room or quota stands
    /// in its way, queueing it when it waits, and returns whether anything was recorded;
    /// `None` when it may launch. A review waits for a fix of its pull request's failing
    /// checks, or for the checks just started at its commit ([`Self::review_waits`]); an
    /// issue that repeats an open one is left, and one not evaluated yet waits
    /// ([`Self::issue_behind_evaluation`]).
    fn gives_way(&self, item: &HubItem, plan: &AutopilotPlan, settings: &Settings) -> Option<bool> {
        let wait = |outcome, detail| self.defer_autopilot(item, plan, outcome, detail);
        if plan.rule == AutopilotRule::ReviewPr
            && let Some(waits) = self.review_waits(item, settings.autopilot(), None)
        {
            return Some(match waits {
                ReviewWaits::ForTheFix => wait(
                    AutopilotOutcome::DeferredCiFix,
                    format!(
                        "Deferred: a fix of PR #{}'s failing checks is queued or under way — \
                         the commit it pushes is reviewed",
                        item.number
                    ),
                ),
                ReviewWaits::ForItsChecks => wait(
                    AutopilotOutcome::DeferredChecks,
                    format!(
                        "Deferred: PR #{}'s checks are still running, and a failure is fixed \
                         before the review",
                        item.number
                    ),
                ),
            });
        }

        Some(match self.issue_behind_evaluation(item, plan, None)? {
            IssueWaits::AsADuplicateOf(older) => self.record_autopilot(
                item,
                plan.rule,
                AutopilotOutcome::SkippedDuplicate,
                format!(
                    "Issue #{} reads as a duplicate of #{older} — left for you",
                    item.number
                ),
            ),
            IssueWaits::ForItsEvaluation => wait(
                AutopilotOutcome::DeferredEvaluation,
                format!(
                    "Deferred: issue #{} is being evaluated, which says whether it repeats \
                     another open issue",
                    item.number
                ),
            ),
        })
    }

    /// Launches `plan` on `item` when `room` and the quota allow, counting it in `room`, and
    /// records what came of it; returns whether anything was recorded: not for a plan that
    /// waits on as it did (the same deferral again), which each retry of the queue would
    /// otherwise tell the page of as a change. A plan that would stop at its Plan Gate waits
    /// too while another of its repository waits there. A pipeline for `item` already under
    /// way is not looked for here: while it runs, its repository has one running, and so the
    /// plan waits for room; one that waits at its Plan Gate, or started since, is refused by
    /// [`crate::run::Runner::start_pipeline`] ([`Error::PipelineActive`]), and the plan is
    /// recorded as skipped, not to be tried again.
    pub(super) fn try_launch_autopilot(
        &self,
        item: &HubItem,
        plan: &AutopilotPlan,
        settings: &Settings,
        room: &mut LaunchRoom,
    ) -> bool {
        self.launch_autopilot(item, plan, settings, room, Launch::Event)
            .unwrap_or(false)
    }

    /// [`Self::try_launch_autopilot`] for `entry`, a plan read from the queue
    /// ([`crate::autopilot::AutopilotManager::pending_entries`]) and launched on `item`, its
    /// item as the Hub holds it now. Every window retries the same queue, from the state file:
    /// the plan is taken out of it before its pipeline starts, which takes a while (`gh`, a
    /// worktree), so a window that finds it taken already launches nothing (#346).
    pub(super) fn try_launch_queued(
        &self,
        entry: &PendingAutopilot,
        item: &HubItem,
        settings: &Settings,
        room: &mut LaunchRoom,
    ) -> bool {
        self.launch_autopilot(item, &entry.plan, settings, room, Launch::Queued(entry))
            .unwrap_or(false)
    }

    /// Retries `entry`, as one window's drain read it, with the room as it stands now: for
    /// the tests, which play the window that read it before another took it.
    #[cfg(test)]
    pub(in crate::site) fn retry_queued(&self, entry: &PendingAutopilot, item: &HubItem) -> bool {
        let settings = self.current_settings();
        let mut room = self.launch_room(settings.autopilot());
        self.try_launch_queued(entry, item, &settings, &mut room)
    }

    /// What holds a launch of `plan` on `item` back now, and what is said of it: no room for it,
    /// no commit in its repository to start from, a plan of its repository that waits for the
    /// engineer, the daily limit, the disk or a quota, each of which it waits for; or,
    /// [`AutopilotOutcome::Failed`], its stages have no agent.
    fn held_back(
        &self,
        item: &HubItem,
        plan: &AutopilotPlan,
        settings: &Settings,
        room: &LaunchRoom,
    ) -> Option<(AutopilotOutcome, String)> {
        let repo_root = real_root(&item.repo_path);
        if let Some(why) = room.no_room_for(&repo_root) {
            return Some((AutopilotOutcome::DeferredConcurrency, why));
        }

        if self.lacks_first_commit(item) {
            let why = "Deferred: this repository has no commit yet for an agent's branch to \
                       start from. Commit once there, or start work on it yourself and Postil \
                       offers to"
                .to_owned();

            return Some((AutopilotOutcome::DeferredFirstCommit, why));
        }

        if let Some(planned) = self.waits_for_a_gate(item, plan) {
            let why = format!("Deferred: the plan of #{planned} waits for your approval first");

            return Some((AutopilotOutcome::DeferredPlanGate, why));
        }

        let daily = settings.autopilot().daily_launch_limit;
        if let Some(hold) = daily.and_then(|limit| self.autopilot.daily_hold(limit)) {
            let why = format!(
                "Deferred: Autopilot is at your daily limit of {}",
                hold.limit
            );

            return Some((AutopilotOutcome::DeferredDailyLimit, why));
        }

        if let Some(hold) = self.autopilot_disk_block(item) {
            let why = format!("Deferred: {}", hold.detail);

            return Some((AutopilotOutcome::DeferredDisk, why));
        }

        self.autopilot_quota_block(item, plan, settings)
    }

    /// [`Self::try_launch_autopilot`], for a plan that came as `launch` says. A catch-up's that
    /// waits is left, with nothing recorded, and `None` returned; its caller has checked already
    /// what it waits for ([`Self::gives_way`]).
    #[expect(
        clippy::too_many_arguments,
        reason = "the plan and its item, the batch's settings and room, and how the plan came"
    )]
    pub(super) fn launch_autopilot(
        &self,
        item: &HubItem,
        plan: &AutopilotPlan,
        settings: &Settings,
        room: &mut LaunchRoom,
        launch: Launch<'_>,
    ) -> Option<bool> {
        if self.autopilot.has_launched_revision(item, plan.rule)
            || self.autopilot.already_launched_for_item(item, plan.rule)
        {
            return Some(false);
        }

        let record = |outcome, detail| self.record_autopilot(item, plan.rule, outcome, detail);
        if let Some((outcome, why)) = self.autopilot_skip_reason(item, plan) {
            return Some(record(outcome, why));
        }

        let queues = !matches!(launch, Launch::CatchUp);
        if queues && let Some(recorded) = self.gives_way(item, plan, settings) {
            return Some(recorded);
        }

        let defer =
            |outcome, detail| queues.then(|| self.defer_autopilot(item, plan, outcome, detail));
        match self.held_back(item, plan, settings, room) {
            Some((AutopilotOutcome::Failed, detail)) => {
                return Some(record(AutopilotOutcome::Failed, detail));
            }
            Some((outcome, detail)) => return defer(outcome, detail),
            None => {}
        }

        // A queued plan is taken out of the queue now, before anything starts: a window that
        // read it too, before this one took it, finds it gone and launches nothing.
        if let Launch::Queued(entry) = launch
            && !self.autopilot.settle_pending(entry)
        {
            return Some(false);
        }

        // Closing, the plan is kept for the next start, with nothing to tell of it.
        let keep = || {
            queues.then(|| {
                self.autopilot.enqueue_pending(item.clone(), plan.clone());
                false
            })
        };
        let runner = match self.runner_for_repo(Path::new(&item.repo_path)) {
            Ok(runner) => runner,
            Err(Error::Closing(_)) => return keep(),
            Err(err) => {
                return Some(record(
                    AutopilotOutcome::Failed,
                    format!("Could not open repo runner: {}", error_chain(&err)),
                ));
            }
        };

        // As the room knows it, read before the start.
        let repo_root = real_root(&item.repo_path);
        // Fetched before the lock, when the event came (`process_autopilot_events`); a launch
        // from the queue goes with what is kept, else with the failing checks.
        let ci_excerpt = if plan.writable_pr {
            autopilot::cached_ci_failure_excerpt(&self.hub, item)
        } else {
            item.ci_failure_excerpt.clone()
        };
        let request = build_autopilot_request(
            item,
            plan,
            self.uses_memory(settings),
            ci_excerpt.as_deref(),
        );

        Some(match runner.start_pipeline(request, settings) {
            Ok(pipeline) => {
                room.running += 1;
                room.running_repos.insert(repo_root);
                self.autopilot.record(
                    item,
                    AutopilotRecord {
                        rule: plan.rule,
                        outcome: AutopilotOutcome::Launched,
                        // The rule is the entry's own, and the page says it in its words.
                        detail: format!("{} ({} lane)", plan.reason, plan.lane.label()),
                        pipeline_id: Some(pipeline.id),
                    },
                )
            }
            // A plan for the item waits at its gate, or a pipeline for it was started
            // meanwhile, here or in another window: made, so nothing to launch.
            Err(Error::PipelineActive(why)) => record(
                AutopilotOutcome::SkippedActivePipeline,
                format!("A pipeline already has this item: {why}"),
            ),
            // Another window was checking the pipelines: a moment's wait, not a failure.
            Err(Error::PipelineOwnerBusy) => {
                return defer(
                    AutopilotOutcome::DeferredConcurrency,
                    "Deferred: another Postil window was checking this repository's pipelines"
                        .to_owned(),
                );
            }
            Err(Error::Closing(_)) => return keep(),
            Err(err) => record(
                AutopilotOutcome::Failed,
                format!("Pipeline start failed: {}", error_chain(&err)),
            ),
        })
    }
}
