//! Autopilot as the [`Site`] runs it: the Hub's events checked against the rules, what they
//! launch started as pipelines under the global and per-repository caps, the queue of plans
//! that wait for a slot, the quota or a resume, and the request a launch is started with.
//!
//! The rules themselves, the queue and the audit trail are `crate::autopilot`; this is the
//! part that needs the site's projects, settings and Hub.

use std::collections::HashSet;
use std::path::Path;
use std::sync::TryLockError;

use super::Site;
use crate::autopilot::{self, AutopilotOutcome, AutopilotRecord, AutopilotRule, RuleMatch};
use crate::hub::HubItem;
use crate::lane::WorkKind;
use crate::run::pipeline::{AutopilotEnd, AutopilotStep, PipelineRun};
use crate::settings::Settings;
use crate::sync::lock;

mod catch_up;
mod holds;
mod launch;
mod queue;
mod request;

use self::launch::{IssueWaits, LaunchRoom};
pub(super) use catch_up::CatchUp;
pub(super) use request::ci_context_for;
#[cfg(test)]
pub(super) use request::{build_autopilot_request, ci_log_for_prompt, failing_checks_for_prompt};

/// How the events of a batch came to Autopilot.
#[derive(Clone, Copy)]
enum Batch<'a> {
    /// Changes a sync saw, or Postil made: each is news.
    Changes,
    /// An issue as it stands once the evaluation it waited for since `since` was applied:
    /// the lane and priority it gave may match a rule the issue's event did not
    /// (`catch_up.rs`). A launch is taken up as an event's: launched, or queued while
    /// Autopilot is paused or has no room.
    Evaluated { since: u64 },
    /// Items as they stand, considered for `rules` since `since`, when Autopilot, or each of
    /// them, was turned on (`catch_up.rs`). Only launched, never queued.
    CatchUp {
        rules: &'a HashSet<AutopilotRule>,
        since: u64,
    },
}

/// What came of a batch of events.
#[derive(Debug, PartialEq, Eq)]
enum Considered {
    /// Each was considered.
    All,
    /// A catch-up left some to consider again later: no room for them now, or they wait.
    Left,
    /// Autopilot's lock was held by a launch, and the batch, which does not wait for it,
    /// considered nothing.
    Busy,
}

impl Site {
    /// What Autopilot needs of `gh` for `events`, asked before its lock is taken, as closing
    /// the window waits on that lock and must not wait for `gh`: the signed-in user per GitHub
    /// host (for authorship-gated rules), and the failed job's log of each CI fix the events
    /// launch, which the launch then reads from the Hub.
    ///
    /// A batch of items as they stand fetches the log only of a fix its rules take up that
    /// is nothing taken up already, so that a catch-up that waits on does not fetch it again
    /// at each look.
    fn ask_gh_before_launching(
        &self,
        events: &[crate::hub::HubEvent],
        items: &[HubItem],
        ap: &crate::settings::AutopilotSettings,
        batch: Batch<'_>,
    ) -> std::collections::HashMap<String, String> {
        let needs_user = ap.auto_fix_my_failing_ci
            || ap.auto_plan_high_priority_issues
            || ap
                .auto_implement_label
                .as_deref()
                .is_some_and(|label| !label.trim().is_empty());

        let mut users = std::collections::HashMap::new();
        if !needs_user {
            return users;
        }

        let mut seen_hosts = HashSet::new();
        for item in items {
            if self.is_closing() {
                break;
            }

            let Some(host) = crate::github::url_host(&item.url) else {
                continue;
            };
            if !seen_hosts.insert(host.to_owned()) {
                continue;
            }

            if let Some(login) =
                self.autopilot
                    .cached_gh_user(&self.agents, Path::new(&item.repo_path), host)
            {
                users.insert(host.to_owned(), login);
            }
        }

        if ap.auto_fix_my_failing_ci {
            for event in events {
                if self.is_closing() {
                    break;
                }

                let Some(item) = items
                    .iter()
                    .find(|i| i.kind == event.kind && i.number == event.number)
                else {
                    continue;
                };
                let user = crate::github::url_host(&item.url).and_then(|h| users.get(h));
                // Only a CI fix is looked for, which a draft's opening does not decide.
                let Some(matched @ RuleMatch::Launch(_)) =
                    autopilot::evaluate_event(event, item, ap, user.map(String::as_str), false)
                else {
                    continue;
                };
                let fixes = matches!(&matched, RuleMatch::Launch(plan) if plan.writable_pr);
                let wanted = match batch {
                    Batch::Changes => true,
                    Batch::Evaluated { .. } => false,
                    Batch::CatchUp { rules, .. } => {
                        rules.contains(&AutopilotRule::FixFailingCi)
                            && !self.taken_up_already(item, &matched)
                    }
                };
                if fixes && wanted {
                    autopilot::fetch_ci_failure_excerpt_sync(&self.agents, &self.hub, item);
                }
            }
        }

        users
    }

    /// Takes up the changes a sync saw (`events`, of `items`) under Autopilot's rules.
    pub(super) fn process_autopilot_events(
        &self,
        events: &[crate::hub::HubEvent],
        items: &[HubItem],
    ) {
        self.consider_autopilot(events, items, Batch::Changes);
    }

    /// Takes up `events`, of `items`, under Autopilot's rules, as `batch` says they came. A
    /// batch of changes waits for Autopilot's lock; any other runs on a thread that must not
    /// (the Hub scheduler's, an evaluation's) and considers nothing while a launch holds it.
    fn consider_autopilot(
        &self,
        events: &[crate::hub::HubEvent],
        items: &[HubItem],
        batch: Batch<'_>,
    ) -> Considered {
        if self.is_closing() {
            return Considered::All;
        }

        let settings = self.current_settings();
        let ap = settings.autopilot();
        if !ap.enabled || events.is_empty() {
            return Considered::All;
        }

        let gh_users = self.ask_gh_before_launching(events, items, ap, batch);
        let _guard = if matches!(batch, Batch::Changes) {
            lock(&self.autopilot_lock)
        } else {
            match self.autopilot_lock.try_lock() {
                Ok(guard) => guard,
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                Err(TryLockError::WouldBlock) => return Considered::Busy,
            }
        };

        if self.is_closing() {
            return Considered::All;
        }

        // Read again: asking gh, and waiting for the lock, may have taken long enough for a
        // rule to be turned off.
        let settings = self.current_settings();
        let ap = settings.autopilot();
        if !ap.enabled {
            return Considered::All;
        }

        let mut room = self.launch_room(ap);

        // How many plans wait is on the page too: a plan can join the queue with nothing
        // recorded, when its deferral repeats one another window wrote.
        let waited = self.autopilot.pending_len();
        let mut changed = false;
        let mut considered = Considered::All;

        // A pull request's failing checks first: a review in the same batch waits for the
        // fix they plan, which it can see only once the fix is launched or queued.
        let fixes_first = events
            .iter()
            .filter(|event| event.event_kind == crate::hub::HubEventKind::PrCiFailed)
            .chain(
                events
                    .iter()
                    .filter(|event| event.event_kind != crate::hub::HubEventKind::PrCiFailed),
            );
        for event in fixes_first {
            let Some(item) = items
                .iter()
                .find(|i| i.kind == event.kind && i.number == event.number)
            else {
                continue;
            };
            let gh_user = crate::github::url_host(&item.url)
                .and_then(|h| gh_users.get(h))
                .map(String::as_str);
            if matches!(batch, Batch::Changes) {
                self.await_evaluation(item, ap, gh_user);
            }

            let Some(matched) =
                autopilot::evaluate_event(event, item, ap, gh_user, self.draft_opened_here(item))
            else {
                continue;
            };
            match batch {
                Batch::Changes => changed |= self.take_up(item, matched, &settings, &mut room),
                Batch::Evaluated { since } | Batch::CatchUp { since, .. } => {
                    if let Batch::CatchUp { rules, .. } = batch
                        && !rules.contains(&matched_rule(&matched))
                    {
                        continue;
                    }

                    if self.taken_up_already(item, &matched) {
                        continue;
                    }

                    // What the issue's evaluation makes of a rule is taken up as its event's
                    // would be: passed over, it is said once; launched, it is no backlog, as an
                    // event awaited it, and what waits, for Resume, a free slot or the user's
                    // name, must show in the sheet and outlast a restart.
                    if matches!(batch, Batch::Evaluated { .. }) {
                        changed |= self.take_up(item, matched, &settings, &mut room);
                        continue;
                    }

                    match self.catch_up_with(item, matched, &settings, &mut room, since) {
                        catch_up::Taken::Recorded(recorded) => changed |= recorded,
                        catch_up::Taken::Waits if catch_up::gives_up(since) => {}
                        catch_up::Taken::Waits => considered = Considered::Left,
                        catch_up::Taken::NoRoom => {
                            considered = Considered::Left;
                            break;
                        }
                    }
                }
            }
        }

        self.after_considering(waited, changed);

        considered
    }

    /// Does what `matched`, a rule's match on `item`, calls for: records a skip, queues a
    /// deferral, queues a launch while paused, or launches within `room`. Returns whether the
    /// page has anything new to show.
    fn take_up(
        &self,
        item: &HubItem,
        matched: RuleMatch,
        settings: &Settings,
        room: &mut LaunchRoom,
    ) -> bool {
        match matched {
            RuleMatch::Skip {
                rule,
                outcome,
                detail,
            } => {
                // Someone else's issue is said once, not at each comment on it: the history
                // holds few entries, and others' issues may be many.
                if outcome == AutopilotOutcome::SkippedNotMyIssue
                    && self.autopilot.said_before(item, rule, outcome)
                {
                    return false;
                }

                self.autopilot.record(
                    item,
                    AutopilotRecord {
                        rule,
                        outcome,
                        detail,
                        pipeline_id: None,
                    },
                );
                true
            }
            RuleMatch::Defer {
                plan,
                outcome,
                detail,
            } => {
                if self.autopilot.already_launched_for_item(item, plan.rule) {
                    return false;
                }

                self.autopilot.record(
                    item,
                    AutopilotRecord {
                        rule: plan.rule,
                        outcome,
                        detail,
                        pipeline_id: None,
                    },
                );
                self.autopilot.enqueue_pending(item.clone(), plan);
                true
            }
            // Paused, even while this batch launched, what a rule would launch is queued, to
            // be checked again and launched once Autopilot is resumed
            // (`drain_pending_autopilot`), not lost.
            RuleMatch::Launch(plan) if self.autopilot.is_paused() => {
                let queued = !self.autopilot.has_launched_revision(item, plan.rule)
                    && !self.autopilot.already_launched_for_item(item, plan.rule);
                if queued {
                    self.autopilot.enqueue_pending(item.clone(), plan);
                }
                queued
            }
            RuleMatch::Launch(plan) => self.try_launch_autopilot(item, &plan, settings, room),
        }
    }

    /// Whether `matched`, what a rule makes of `item` as it stands, is nothing new, and so
    /// passed over unrecorded, where an event would record it: the history says it once, not
    /// at each look.
    ///
    /// A skip the rule recorded for the item already, at any revision of it (of its commit,
    /// for a pull request). A launch, or a plan that would wait, that the rule took up at the
    /// item's revision already ([`autopilot::AutopilotManager::considered`]), or whose work
    /// was done or is under way: the issue was built or planned, has an open pull request (one
    /// Postil opened included), or any pipeline for it did not fail, in this window or another
    /// (the engineer's own, under way, at a decision, completed or stopped); the pull request
    /// was reviewed at its commit, the rule launched at its commit already, a pipeline holds
    /// it, or a fix of its checks may still push.
    fn taken_up_already(&self, item: &HubItem, matched: &RuleMatch) -> bool {
        let plan = match matched {
            RuleMatch::Skip { rule, outcome, .. } => {
                return self.autopilot.said_before(item, *rule, *outcome);
            }
            RuleMatch::Launch(plan) | RuleMatch::Defer { plan, .. } => plan,
        };
        let rule = plan.rule;
        let is_pr = item.kind == WorkKind::PullRequest;

        self.autopilot.considered(item, rule)
            || self.autopilot.already_launched_for_item(item, rule)
            || (is_pr && self.autopilot.launched_at_head(item, rule))
            || self.autopilot_skip_reason(item, plan).is_some()
            || self
                .runner_for_repo(Path::new(&item.repo_path))
                .is_ok_and(|runner| {
                    if is_pr {
                        runner.holds_item(item.kind, item.number)
                            || (rule == AutopilotRule::FixFailingCi
                                && runner.ci_fix_under_way(item.number, item.head_oid.as_deref()))
                    } else {
                        runner.worked_on(item.kind, item.number)
                    }
                })
    }

    /// Tells what a batch of Autopilot's came to, `waited` plans having waited before it and
    /// `changed` saying whether it recorded anything: the page, when the history or the queue
    /// changed, and the scheduler, only for a plan the batch queued. One already waiting is
    /// retried within [`crate::hub::PENDING_RETRY`] anyway. A catch-up runs on the scheduler's
    /// own tick, and woke it at once again for any plan waiting, so it ran tick after tick
    /// with no pause while a plan waited for the quota, which pushed the queued time on a
    /// second each (#346).
    fn after_considering(&self, waited: usize, changed: bool) {
        let waiting = self.autopilot.pending_len();
        if waiting > waited {
            self.wake_for_pending();
        }
        if changed || waiting != waited {
            (self.signals.hub)();
        }
    }

    /// Wakes the Hub's scheduler when plans wait, so it retries them within
    /// [`crate::hub::PENDING_RETRY`] rather than sleeping out a whole sync interval first.
    pub(super) fn wake_for_pending(&self) {
        if self.autopilot.has_pending() {
            self.hub.wake_scheduler();
        }
    }

    /// Ends a saved pause when a change of the settings, from `before` to `after`, turns
    /// Autopilot off or on: off already starts nothing, and turned on again it runs, as its
    /// sheet's Turn on says, not paused by a pause nobody could see or end while it was off.
    /// Turning on ends one too, for a pause kept through an off this did not see: the settings
    /// file edited by hand, or a stale window's Pause pressed while it was off.
    pub(super) fn end_pause_at_switch(
        &self,
        before: &crate::settings::AutopilotSettings,
        after: &crate::settings::AutopilotSettings,
    ) {
        if before.enabled != after.enabled && self.autopilot.is_paused() {
            self.autopilot.set_paused(false);
        }
    }

    /// Whether `item` is a draft pull request Postil opened from a thread of its repository,
    /// which the review rule reviews before it is marked ready
    /// ([`autopilot::reviews_pull_request`]). Not asked of a ready one, nor of any other item.
    fn draft_opened_here(&self, item: &HubItem) -> bool {
        item.kind == WorkKind::PullRequest
            && item.is_draft
            && self
                .repo_at(&item.repo_path)
                .and_then(|repo| crate::thread::that_opened(&repo, item.number, &item.url))
                .is_some()
    }

    /// The repository at `repo_path`: the open one, the Hub's, or opened now.
    fn repo_at(&self, repo_path: &str) -> Option<std::sync::Arc<crate::repo::Repo>> {
        self.repo()
            .ok()
            .filter(|open| open.root() == Path::new(repo_path))
            .or_else(|| self.hub.cached_repo(repo_path))
            .or_else(|| {
                crate::repo::Repo::open(Path::new(repo_path))
                    .ok()
                    .map(std::sync::Arc::new)
            })
    }
}

/// What Autopilot's history says of the step taken for `pipeline`, which it launched and
/// which completed ([`crate::run::pipeline::AutopilotEnd`]): the outcome and its detail.
/// `None` for a pipeline with no such step, or one still being taken.
pub(super) fn step_outcome(pipeline: &PipelineRun) -> Option<(AutopilotOutcome, String)> {
    let step = pipeline.autopilot_step()?;
    let (opened, to_open) = match step {
        AutopilotStep::Open => (
            (
                AutopilotOutcome::OpenedPullRequest,
                "Opened the draft pull request",
            ),
            "open the draft pull request",
        ),
        AutopilotStep::Push => (
            (
                AutopilotOutcome::PushedFix,
                "Pushed the fix to the pull request",
            ),
            "push the fix",
        ),
    };
    Some(match pipeline.autopilot_end.as_ref()? {
        AutopilotEnd::UnderWay => return None,
        AutopilotEnd::Done => (opened.0, opened.1.to_owned()),
        AutopilotEnd::Left { why } => (
            AutopilotOutcome::SkippedPullRequest,
            format!("Left for you to {to_open}: {why}"),
        ),
        AutopilotEnd::Failed { why } => (
            AutopilotOutcome::Failed,
            format!("Could not {to_open}: {why}"),
        ),
    })
}

/// The rule `matched` is of.
fn matched_rule(matched: &RuleMatch) -> AutopilotRule {
    match matched {
        RuleMatch::Launch(plan) | RuleMatch::Defer { plan, .. } => plan.rule,
        RuleMatch::Skip { rule, .. } => *rule,
    }
}
