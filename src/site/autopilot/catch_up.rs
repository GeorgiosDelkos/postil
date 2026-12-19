//! What Autopilot takes up of items as they stand, with no event to raise it: the open issues
//! and pull requests of the watched repositories once Autopilot, or one of its rules, is
//! turned on, as what came while it was off raised events it did not act on; and an issue
//! once its evaluation is applied, as the lane and priority it gave may match a rule its last
//! event did not.
//!
//! Neither queues: a catch-up leaves what has no room, or waits, for the scheduler's next
//! tick, and so never pushes out of the queue a plan an event made, nor records a deferral
//! for each item of a backlog.

use std::collections::HashSet;

use super::{Batch, Considered, IssueWaits, LaunchRoom};
use crate::autopilot::{AutopilotOutcome, AutopilotRule, ReviewWaits, RuleMatch};
use crate::hub::HubItem;
use crate::lane::WorkKind;
use crate::settings::{AutopilotSettings, Settings};
use crate::site::Site;
use crate::sync::lock;

/// What the history says an item came to Autopilot as, when a catch-up took it up.
const STANDING: &str = "Open when Autopilot was turned on";

/// The catch-up under way, and the evaluated issues that wait for Autopilot's lock.
#[derive(Default)]
pub(in crate::site) struct CatchUp {
    /// The rules turned on, in this window, whose catch-up is not done.
    rules: HashSet<AutopilotRule>,
    /// The repositories the catch-up of `rules` is done with.
    done: HashSet<String>,
    /// Counts the catch-ups started, so that one that ends finds whether another began meanwhile.
    round: u64,
    /// Issues whose evaluation was applied while a launch held Autopilot's lock, by repository
    /// and number.
    evaluated: Vec<(String, u64)>,
}

/// What a catch-up made of one item's match.
pub(super) enum Taken {
    /// Passed over, or launched; `true` when the page has anything new to show.
    Recorded(bool),
    /// Waits for something to come of it (its checks, a fix, its evaluation, the gh user):
    /// considered again at the next tick.
    Waits,
    /// No room for a launch, in the repository or at all, or the quota is spent: the rest of
    /// the repository is considered again at the next tick.
    NoRoom,
}

/// The rules `ap` has on: none while Autopilot is off.
fn rules_on(ap: &AutopilotSettings) -> HashSet<AutopilotRule> {
    if !ap.enabled {
        return HashSet::new();
    }
    let label = ap
        .auto_implement_label
        .as_deref()
        .is_some_and(|label| !label.trim().is_empty());
    [
        (ap.auto_review_prs, AutopilotRule::ReviewPr),
        (ap.auto_plan_high_priority_issues, AutopilotRule::PlanIssue),
        (ap.auto_fix_my_failing_ci, AutopilotRule::FixFailingCi),
        (label, AutopilotRule::ImplementEasyIssue),
    ]
    .into_iter()
    .filter_map(|(on, rule)| on.then_some(rule))
    .collect()
}

impl Site {
    /// Starts a catch-up of the rules a save turned on, from `before` to `after`: every rule
    /// when it turned Autopilot on, else each rule switched on while it was on. A label to
    /// build issues by that was changed, not set, turns no rule on.
    pub(in crate::site) fn start_autopilot_catch_up(
        &self,
        before: &AutopilotSettings,
        after: &AutopilotSettings,
    ) {
        let before = rules_on(before);
        let turned_on: Vec<AutopilotRule> = rules_on(after)
            .into_iter()
            .filter(|rule| !before.contains(rule))
            .collect();
        if turned_on.is_empty() {
            return;
        }
        let mut catch_up = lock(&self.autopilot_catch_up);
        catch_up.rules.extend(turned_on);
        catch_up.done.clear();
        catch_up.round += 1;
    }

    /// Considers the open issues and pull requests of each watched repository as they stand,
    /// for the rules turned on, as if each had just been opened; and the evaluated issues that
    /// waited for Autopilot's lock. Run at each tick of the Hub's scheduler, and idle, with
    /// nothing read, when neither is under way.
    ///
    /// A repository is taken once a sync of it landed in this window, so that what is
    /// considered is GitHub's as of now, not a cache from before. What a rule already took up,
    /// or that was done already, here or in another window, is passed over unrecorded
    /// ([`Site::taken_up_already`]), and so is a skip: what the rules leave out is not news.
    /// A repository with no room left for a launch, or items that wait, is taken again at the
    /// next tick, and the catch-up ends once each repository was taken in full. Returns
    /// whether any is left.
    pub(in crate::site) fn catch_up_autopilot(&self) -> bool {
        let rechecks_left = self.recheck_evaluated_issues();
        if self.is_closing() {
            return false;
        }
        let settings = self.current_settings();
        let on = rules_on(settings.autopilot());
        let (rules, round, done) = {
            let mut catch_up = lock(&self.autopilot_catch_up);
            catch_up.rules.retain(|rule| on.contains(rule));
            if catch_up.rules.is_empty() {
                catch_up.done.clear();
                return rechecks_left;
            }
            (
                catch_up.rules.clone(),
                catch_up.round,
                catch_up.done.clone(),
            )
        };
        // Resumed, what was left is taken then.
        if self.autopilot.is_paused() {
            return true;
        }
        let mut left = false;
        for (path, ready) in self.hub.watched_repos() {
            if done.contains(&path) {
                continue;
            }
            if self.is_closing() {
                return false;
            }
            if !ready {
                left = true;
                continue;
            }
            let items = self.hub.items_of(&path);
            let events = crate::hub::standing_events(&items, STANDING);
            if self.consider_autopilot(&events, &items, Batch::CatchUp(&rules)) == Considered::All {
                let mut catch_up = lock(&self.autopilot_catch_up);
                if catch_up.round == round {
                    catch_up.done.insert(path);
                }
            } else {
                left = true;
            }
        }
        if !left {
            let mut catch_up = lock(&self.autopilot_catch_up);
            if catch_up.round == round {
                catch_up.rules.clear();
                catch_up.done.clear();
            }
        }
        left || rechecks_left
    }

    /// Considers `item`, an issue whose evaluation was just applied, as it stands: the lane and
    /// priority the evaluation gave it may match a rule that the issue's last event did not
    /// (an issue labelled to be built, whose triage first gave it the middle lane, is built
    /// once its evaluation finds it easy), with no event to say so. Run on the evaluation's
    /// thread, which must not wait for a launch: while one holds Autopilot's lock, the issue is
    /// left for the scheduler's next tick.
    pub(in crate::site) fn consider_evaluated_issue(&self, item: &HubItem) {
        if self.consider_evaluated(item) == Considered::Busy {
            lock(&self.autopilot_catch_up)
                .evaluated
                .push((item.repo_path.clone(), item.number));
            self.hub.wake_scheduler();
        }
    }

    fn consider_evaluated(&self, item: &HubItem) -> Considered {
        let event = crate::hub::standing_event(
            item,
            crate::hub::HubEventKind::IssueUpdated,
            "Issue evaluated",
        );
        self.consider_autopilot(
            std::slice::from_ref(&event),
            std::slice::from_ref(item),
            Batch::Evaluated,
        )
    }

    /// Considers the evaluated issues that waited for Autopilot's lock, as they stand now;
    /// returns whether any waits on.
    fn recheck_evaluated_issues(&self) -> bool {
        let waiting = std::mem::take(&mut lock(&self.autopilot_catch_up).evaluated);
        let mut busy = Vec::new();
        for (repo_path, number) in waiting {
            let Some(item) = self.hub.find_item(&repo_path, WorkKind::Issue, number) else {
                continue;
            };
            if self.consider_evaluated(&item) == Considered::Busy {
                busy.push((repo_path, number));
            }
        }
        let left = !busy.is_empty();
        lock(&self.autopilot_catch_up).evaluated.extend(busy);
        left
    }

    /// Does what `matched`, a rule's match on `item` that the catch-up has not taken up
    /// before, calls for, under Autopilot's lock: a launch within `room`, if nothing keeps it
    /// waiting. Nothing is queued, and no wait recorded: what waits is considered again.
    pub(super) fn catch_up_with(
        &self,
        item: &HubItem,
        matched: RuleMatch,
        settings: &Settings,
        room: &mut LaunchRoom,
    ) -> Taken {
        let plan = match matched {
            RuleMatch::Skip { .. } => return Taken::Recorded(false),
            RuleMatch::Defer { .. } => return Taken::Waits,
            RuleMatch::Launch(plan) => plan,
        };
        if self.autopilot.is_paused() {
            return Taken::NoRoom;
        }
        if plan.rule == AutopilotRule::ReviewPr
            && let Some(ReviewWaits::ForTheFix | ReviewWaits::ForItsChecks) =
                self.review_waits(item, settings.autopilot())
        {
            return Taken::Waits;
        }
        match self.issue_behind_evaluation(item, &plan) {
            Some(IssueWaits::AsADuplicateOf(_)) => return Taken::Recorded(false),
            Some(IssueWaits::ForItsEvaluation) => return Taken::Waits,
            None => {}
        }
        let repo_root = std::fs::canonicalize(&item.repo_path)
            .unwrap_or_else(|_| std::path::PathBuf::from(&item.repo_path));
        if room.running_repos.contains(&repo_root) || room.running >= room.max {
            return Taken::NoRoom;
        }
        if plan.human_gate && room.gated_repos.contains(&repo_root) {
            return Taken::Waits;
        }
        if self
            .autopilot_quota_block(item, &plan, settings)
            .is_some_and(|(outcome, _)| outcome == AutopilotOutcome::DeferredQuota)
        {
            return Taken::NoRoom;
        }
        Taken::Recorded(self.try_launch_autopilot(item, &plan, settings, room))
    }
}
