//! What Autopilot takes up of items as they stand, with no event to raise it: the open issues
//! and pull requests of the watched repositories once Autopilot, or one of its rules, is
//! turned on, as what came while it was off raised events it did not act on; and an issue
//! whose evaluation an event of it waited for, once it is applied, as the lane and priority
//! it gave may match a rule the event did not.
//!
//! A catch-up neither queues nor records a wait: what has no room, or waits, is left for the
//! scheduler's next tick, so that a backlog never pushes out of the queue a plan an event
//! made, nor fills the history with deferrals. An evaluated issue's launch is taken up as its
//! event's would be (launched, or queued while Autopilot is paused or has no room); what else
//! of it waits is left for the next tick too. What still waits [`GIVE_UP_SECS`] after it was
//! first looked at is given up.
//!
//! A launch the disk holds is still queued by nothing, but the sheet lists it for as long as
//! the hold lasts ([`CatchUpHeld`]), so that turning Autopilot on while the disk is low says
//! what waits and that it is tried again (issue #381). It lists a plan held behind another
//! that waits at its gate too, which is not given up: the engineer may take days to answer.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::{Batch, Considered, IssueWaits, Launch, LaunchRoom, real_root};
use crate::autopilot::{Authorship, AutopilotOutcome, AutopilotRule, CatchUpHeld, RuleMatch};
use crate::hub::HubItem;
use crate::lane::WorkKind;
use crate::settings::{AutopilotSettings, Settings};
use crate::site::Site;
use crate::sync::lock;
use crate::usage::now_secs;

/// What the history says an item came to Autopilot as, when a catch-up took it up.
const STANDING: &str = "Open when Autopilot was turned on";

/// How long a catch-up, or an evaluated issue, looks again at what waits (its checks, a fix,
/// the signed-in user): past it, what still waits is given up. As long as the wait
/// for a pull request's checks, which a catch-up's start begins, as the wait for an issue's
/// evaluation does.
const GIVE_UP_SECS: u64 = crate::autopilot::CHECKS_HOLD_SECS;

/// How long after an event of an issue that had no evaluation the evaluation that lands is
/// still taken up.
const AWAITED_SECS: u64 = 30 * 60;

/// The most issues an evaluation is awaited for at once: the oldest is let go.
const MAX_AWAITED: usize = 256;

/// The catch-up under way, and the issues whose evaluation is awaited.
#[derive(Default)]
pub(in crate::site) struct CatchUp {
    /// The rules turned on, in this window, whose catch-up is not done.
    rules: HashSet<AutopilotRule>,
    /// The repositories the catch-up of `rules` is done with.
    done: HashSet<String>,
    /// Counts the catch-ups started, so that one that ends finds whether another began meanwhile.
    round: u64,
    /// When the catch-up of `rules` started (Unix seconds).
    started: u64,
    /// The issues whose evaluation the catch-up asked for, by repository and number: asked
    /// once.
    asked: HashSet<(String, u64)>,
    /// The issues an event of which came with no evaluation of them while an issue rule was
    /// on, by repository and number: taken up once their evaluation lands.
    awaited: HashMap<(String, u64), Awaited>,
    /// The evaluated issues left for the next tick (no room, they wait, or a launch held
    /// Autopilot's lock), by repository and number, and since when they were awaited.
    evaluated: Vec<(String, u64, u64)>,
    /// Counts the passes of the catch-up over the repositories, so that one finds what the
    /// pass before it held and this one did not.
    pass: u64,
    /// The launch the catch-up holds in each repository, by its [`real_root`] and what holds
    /// it, and the pass that last held it.
    held: HashMap<(PathBuf, Hold), (CatchUpHeld, u64)>,
}

/// What holds a catch-up's launch for as long as it lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Hold {
    Disk,
    /// Another plan of the repository waits at its gate.
    Plan,
    /// The repository has no commit to start from.
    FirstCommit,
}

/// An issue whose evaluation is awaited.
struct Awaited {
    /// When its latest event that awaits it came (Unix seconds).
    since: u64,
    /// The revision of the issue then.
    revision: String,
    /// Whether the evaluation of that revision was asked for.
    asked: bool,
}

impl CatchUp {
    /// Forgets the launches held; returns whether any was.
    fn forget_held(&mut self) -> bool {
        let any = !self.held.is_empty();
        self.held.clear();

        any
    }

    /// Ends the catch-up of `rules`; returns whether a launch was held.
    fn end(&mut self) -> bool {
        self.rules.clear();
        self.done.clear();
        self.asked.clear();

        self.forget_held()
    }

    /// Awaits, from `now`, the evaluation of `revision` of the issue `key`, letting go of what
    /// waited too long, and of the oldest past [`MAX_AWAITED`]. Returns whether that evaluation
    /// is still to be asked for: once a revision, as an event of a later one (a label added
    /// minutes after the issue was opened) may be the first a rule could take the issue for.
    fn await_revision(&mut self, key: &(String, u64), revision: &str, now: u64) -> bool {
        let awaited = &mut self.awaited;
        awaited.retain(|_, issue| now.saturating_sub(issue.since) < AWAITED_SECS);
        if awaited
            .get(key)
            .is_some_and(|issue| issue.asked && issue.revision == revision)
        {
            return false;
        }

        if !awaited.contains_key(key)
            && awaited.len() >= MAX_AWAITED
            && let Some(oldest) = awaited
                .iter()
                .min_by_key(|(_, issue)| issue.since)
                .map(|(key, _)| key.clone())
        {
            awaited.remove(&oldest);
        }

        awaited.insert(
            key.clone(),
            Awaited {
                since: now,
                revision: revision.to_owned(),
                asked: false,
            },
        );

        true
    }

    /// Notes that the evaluation of `revision` of the issue `key` was asked for, unless
    /// another revision of it is awaited by now.
    fn note_asked(&mut self, key: &(String, u64), revision: &str) {
        if let Some(issue) = self.awaited.get_mut(key)
            && issue.revision == revision
        {
            issue.asked = true;
        }
    }
}

/// What a catch-up made of one item's match.
pub(super) enum Taken {
    /// Passed over, given up, or launched; `true` when the page has anything new to show.
    Recorded(bool),
    /// Waits for something to come of it (its checks, a fix, its evaluation, the gh user):
    /// considered again at the next tick.
    Waits,
    /// Waits for the engineer, to answer another plan of the repository or to make its first
    /// commit, however long: as [`Self::Waits`], but never given up.
    ForTheEngineer,
    /// No room for a launch, in the repository or at all, or the quota is spent: the rest of
    /// the repository is considered again at the next tick.
    NoRoom,
}

/// Whether what waits since `since` is given up: it waited [`GIVE_UP_SECS`].
pub(super) fn gives_up(since: u64) -> bool {
    now_secs().saturating_sub(since) >= GIVE_UP_SECS
}

/// The rules `ap` has on: none while Autopilot is off.
fn rules_on(ap: &AutopilotSettings) -> HashSet<AutopilotRule> {
    if !ap.enabled {
        return HashSet::new();
    }
    [
        (ap.auto_review_prs, AutopilotRule::ReviewPr),
        (ap.auto_plan_high_priority_issues, AutopilotRule::PlanIssue),
        (ap.auto_fix_my_failing_ci, AutopilotRule::FixFailingCi),
        (
            ap.implement_label().is_some(),
            AutopilotRule::ImplementEasyIssue,
        ),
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
        catch_up.asked.clear();
        catch_up.round += 1;
        catch_up.started = now_secs();
    }

    /// Considers the open issues and pull requests of each watched repository as they stand,
    /// for the rules turned on, as if each had just been opened; and the evaluated issues left
    /// for this tick. Run at each tick of the Hub's scheduler, and idle, with nothing read,
    /// when neither is under way.
    ///
    /// A repository is taken once a sync of it landed in this window, so that what is
    /// considered is GitHub's as of now, not a cache from before; one with a pipeline running,
    /// or all of them while the limit is reached, is not read. What a rule already took up,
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
        let (rules, round, since, done) = {
            let mut catch_up = lock(&self.autopilot_catch_up);
            catch_up.rules.retain(|rule| on.contains(rule));
            if catch_up.rules.is_empty() {
                let forgot = catch_up.end();
                drop(catch_up);
                if forgot {
                    (self.signals.hub)();
                }

                return rechecks_left;
            }

            catch_up.pass += 1;
            (
                catch_up.rules.clone(),
                catch_up.round,
                catch_up.started,
                catch_up.done.clone(),
            )
        };

        // Resumed, what was left is taken then.
        if self.autopilot.is_paused() {
            return true;
        }

        let room = self.launch_room(settings.autopilot());
        if room.running >= room.max {
            // Nothing is considered: what was held waits for a slot first.
            self.forget_held_unless(|_| false);

            return true;
        }

        let watched = self.hub.watched_repos();
        let paths: HashSet<PathBuf> = watched.iter().map(|(path, _)| real_root(path)).collect();
        self.forget_held_unless(|held| paths.contains(held));

        let mut left = false;
        for (path, ready) in watched {
            if done.contains(&path) {
                continue;
            }

            if self.is_closing() {
                return false;
            }

            let root = real_root(&path);
            if !ready || room.running_repos.contains(&root) {
                // Not considered: a launch held here before waits for the pipeline first.
                self.forget_held_before(&root);
                left = true;
                continue;
            }

            let items = self.hub.items_of(&path);
            let events = crate::hub::standing_events(&items, STANDING);
            let batch = Batch::CatchUp {
                rules: &rules,
                since,
            };
            let considered = self.consider_autopilot(&events, &items, batch);
            // Considered, the repository's launches held are those this pass held, if any:
            // what it held before found room, or waits for something else.
            if considered != Considered::Busy {
                self.forget_held_before(&root);
            }

            if considered == Considered::All {
                let mut catch_up = lock(&self.autopilot_catch_up);
                if catch_up.round == round {
                    catch_up.done.insert(path);
                }
            } else {
                left = true;
            }
        }

        if !left {
            self.change_held(|catch_up| catch_up.round == round && catch_up.end());
        }

        left || rechecks_left
    }

    /// Has `change` change the catch-up, nudging the page when it says that what is held changed.
    fn change_held(&self, change: impl FnOnce(&mut CatchUp) -> bool) {
        // The lock is let go before the page is nudged.
        let changed = change(&mut lock(&self.autopilot_catch_up));
        if changed {
            (self.signals.hub)();
        }
    }

    /// Forgets the launches held in the repositories whose key `keep` refuses.
    fn forget_held_unless(&self, keep: impl Fn(&Path) -> bool) {
        self.change_held(|catch_up| {
            let before = catch_up.held.len();
            catch_up.held.retain(|(path, _), _| keep(path));

            catch_up.held.len() < before
        });
    }

    /// Forgets the launches held in the repository of key `root` that this pass of the catch-up
    /// did not hold.
    fn forget_held_before(&self, root: &Path) {
        self.change_held(|catch_up| {
            let pass = catch_up.pass;
            let before = catch_up.held.len();
            catch_up
                .held
                .retain(|(path, _), (_, held_in)| path != root || *held_in == pass);

            catch_up.held.len() < before
        });
    }

    /// Notes that the catch-up holds the launch `held` for `hold`: news when it holds another
    /// than before there. Of several that one pass holds for the same, the first is kept.
    fn note_held(&self, hold: Hold, held: &CatchUpHeld) {
        let key = (real_root(&held.repo_path), hold);
        self.change_held(|catch_up| {
            let pass = catch_up.pass;
            if catch_up
                .held
                .get(&key)
                .is_some_and(|(_, held_in)| *held_in == pass)
            {
                return false;
            }

            let was = catch_up.held.insert(key, (held.clone(), pass));

            was.is_none_or(|(was, _)| was != *held)
        });
    }

    /// The launches the catch-up holds, by repository name.
    pub(in crate::site) fn catch_up_held(&self) -> Vec<CatchUpHeld> {
        let mut held: Vec<CatchUpHeld> = lock(&self.autopilot_catch_up)
            .held
            .values()
            .map(|(held, _)| held.clone())
            .collect();
        held.sort_by(|a, b| a.repo_name.cmp(&b.repo_name).then(a.number.cmp(&b.number)));

        held
    }

    /// Moves the start of the catch-up under way `secs` back.
    #[cfg(test)]
    pub(in crate::site) fn backdate_autopilot_catch_up(&self, secs: u64) {
        let mut catch_up = lock(&self.autopilot_catch_up);
        catch_up.started = catch_up.started.saturating_sub(secs);
    }

    /// Notes that `item`, of an event, is an issue that has no evaluation of it as it is now
    /// while a rule that takes up issues is on: the evaluation that lands may match the rule
    /// where the issue's triage did not ([`Self::consider_evaluated_issue`]). Its evaluation
    /// is asked for once for each revision an event brings, pushing out none another asked for:
    /// a change of its labels drops the one it had, and nothing else may ask for it again while
    /// the Hub does not show it (issue #381). One the full urgent queue refuses is left to the
    /// background evaluator. It is asked for only when what it gives may make a rule take the
    /// issue: with only the rule that builds labelled issues on, an issue without that label is not
    /// evaluated ahead of the rest, as eight such asks would fill the urgent queue and refuse the
    /// labelled issue's. Nor is one that is not `user`'s, the signed-in one when known.
    pub(super) fn await_evaluation(
        &self,
        item: &HubItem,
        ap: &AutopilotSettings,
        user: Option<&str>,
    ) {
        let on = rules_on(ap);
        if item.kind != WorkKind::Issue
            || !crate::hub::eval::lacks_evaluation(item)
            || !(on.contains(&AutopilotRule::ImplementEasyIssue)
                || on.contains(&AutopilotRule::PlanIssue))
            || crate::autopilot::authorship(item, user) == Authorship::Theirs
        {
            return;
        }

        // Awaited before it is asked for: it may land at once.
        let key = (item.repo_path.clone(), item.number);
        if !lock(&self.autopilot_catch_up).await_revision(&key, &item.revision, now_secs()) {
            return;
        }

        let may_take = on.contains(&AutopilotRule::PlanIssue)
            || crate::autopilot::has_implement_label(item, ap).is_some();
        if may_take && self.ask_issue_evaluation(item, None, false) {
            lock(&self.autopilot_catch_up).note_asked(&key, &item.revision);
        }
    }

    /// Considers `item`, an issue whose evaluation was just applied, as it stands, if an event
    /// of it awaited the evaluation ([`Self::await_evaluation`]): the lane and priority the
    /// evaluation gave it may match a rule that the issue's event did not (an issue labelled
    /// to be built, whose triage first gave it the middle lane, is built once its evaluation
    /// finds it easy). The evaluation of an issue no event awaited, which the background
    /// evaluator makes of each issue in turn, takes up nothing: that would catch up on the
    /// backlog unasked. A launch is launched, or queued while Autopilot is paused or has no
    /// room, as its event's would be, so that it shows in the sheet, outlasts a restart and
    /// launches at Resume or once a slot frees up; what waits otherwise, and an issue that
    /// came while a launch held Autopilot's lock (this runs on the evaluation's thread, which
    /// must not wait for it), are left for the scheduler's next tick.
    pub(in crate::site) fn consider_evaluated_issue(&self, item: &HubItem) {
        let now = now_secs();
        let awaited = lock(&self.autopilot_catch_up)
            .awaited
            .remove(&(item.repo_path.clone(), item.number))
            .map(|issue| issue.since)
            .filter(|since| now.saturating_sub(*since) < AWAITED_SECS);
        let Some(since) = awaited else {
            return;
        };
        if self.consider_evaluated(item) != Considered::All {
            lock(&self.autopilot_catch_up).evaluated.push((
                item.repo_path.clone(),
                item.number,
                since,
            ));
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

    /// Considers the evaluated issues left for this tick, as they stand now; returns whether
    /// any is left for the next. One left for [`GIVE_UP_SECS`] is given up.
    fn recheck_evaluated_issues(&self) -> bool {
        let waiting = std::mem::take(&mut lock(&self.autopilot_catch_up).evaluated);
        let mut left = Vec::new();
        for (repo_path, number, since) in waiting {
            if gives_up(since) {
                continue;
            }

            let Some(item) = self.hub.find_item(&repo_path, WorkKind::Issue, number) else {
                continue;
            };
            if self.consider_evaluated(&item) != Considered::All {
                left.push((repo_path, number, since));
            }
        }

        let any = !left.is_empty();
        lock(&self.autopilot_catch_up).evaluated.extend(left);

        any
    }

    /// Asks once for `item`'s evaluation, for a catch-up or an evaluated issue, pushing out
    /// none another asked for; returns whether one is on its way: asked for now or before,
    /// or to be asked for again once the urgent queue has room.
    pub(super) fn ask_evaluation_once(&self, item: &HubItem) -> bool {
        let key = (item.repo_path.clone(), item.number);
        if lock(&self.autopilot_catch_up).asked.contains(&key) {
            return true;
        }

        if self.ask_issue_evaluation(item, None, false) {
            lock(&self.autopilot_catch_up).asked.insert(key);

            return true;
        }

        self.issue_eval.urgent_is_full()
    }

    /// Does what `matched`, a rule's match on `item` that was not taken up before, calls for,
    /// under Autopilot's lock, as it stands since `since`: a launch within `room`, if nothing
    /// keeps it waiting. Nothing is queued, and no wait recorded: what waits is considered
    /// again, until it is given up ([`gives_up`]).
    #[expect(
        clippy::too_many_arguments,
        reason = "the match and the batch's settings, room and start, of one caller \
                  (`Site::consider_autopilot`)"
    )]
    pub(super) fn catch_up_with(
        &self,
        item: &HubItem,
        matched: RuleMatch,
        settings: &Settings,
        room: &mut LaunchRoom,
        since: u64,
    ) -> Taken {
        let plan = match matched {
            RuleMatch::Skip { .. } => return Taken::Recorded(false),
            RuleMatch::Defer { .. } => return Taken::Waits,
            RuleMatch::Launch(plan) => plan,
        };

        if self.autopilot.is_paused() {
            return Taken::NoRoom;
        }

        // Room first: what has none asks for nothing (an evaluation, say) it would not use.
        let repo_root = real_root(&item.repo_path);
        if room.no_room_for(&repo_root).is_some() {
            return Taken::NoRoom;
        }

        // It may hold for a day, far past when what merely waits is given up.
        let daily = settings.autopilot().daily_launch_limit;
        if daily.is_some_and(|limit| self.autopilot.daily_hold(limit).is_some()) {
            return Taken::NoRoom;
        }

        if plan.rule == AutopilotRule::ReviewPr
            && self
                .review_waits(item, settings.autopilot(), Some(since))
                .is_some()
        {
            return Taken::Waits;
        }

        match self.issue_behind_evaluation(item, &plan, Some(since)) {
            Some(IssueWaits::AsADuplicateOf(_)) => return Taken::Recorded(false),
            Some(IssueWaits::ForItsEvaluation) => return Taken::Waits,
            None => {}
        }

        // Not `NoRoom`: a pull request's launch starts from its own commit.
        if self.lacks_first_commit(item) {
            let held = CatchUpHeld {
                needs_commit: true,
                ..CatchUpHeld::of(item, plan.rule, None)
            };
            self.note_held(Hold::FirstCommit, &held);

            return Taken::ForTheEngineer;
        }

        // After its evaluation, which is asked for while it waits here: the plan before may be
        // answered long after the wait for an evaluation is over.
        if let Some(planned) = self.waits_for_a_gate(item, &plan) {
            self.note_held(Hold::Plan, &CatchUpHeld::of(item, plan.rule, Some(planned)));

            return Taken::ForTheEngineer;
        }

        // Low on disk, nothing launches: what is left waits for room, and the sheet lists
        // what would launch first.
        if self.autopilot_disk_block(item).is_some() {
            self.note_held(Hold::Disk, &CatchUpHeld::of(item, plan.rule, None));

            return Taken::NoRoom;
        }

        if self
            .autopilot_quota_block(item, &plan, settings)
            .is_some_and(|(outcome, _)| outcome == AutopilotOutcome::DeferredQuota)
        {
            return Taken::NoRoom;
        }

        match self.launch_autopilot(item, &plan, settings, room, Launch::CatchUp) {
            Some(recorded) => Taken::Recorded(recorded),
            None => Taken::Waits,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn issue(number: u64) -> (String, u64) {
        ("/r".to_owned(), number)
    }

    #[test]
    fn an_evaluation_is_asked_for_once_a_revision() {
        let mut catch_up = CatchUp::default();
        assert!(catch_up.await_revision(&issue(1), "a", 10));
        assert!(
            catch_up.await_revision(&issue(1), "a", 11),
            "refused, it is asked for at the next event"
        );

        catch_up.note_asked(&issue(1), "a");
        assert!(!catch_up.await_revision(&issue(1), "a", 12));
        assert!(catch_up.await_revision(&issue(1), "b", 13));

        // The ask of the revision before, noted late, is none of this one.
        catch_up.note_asked(&issue(1), "a");
        assert!(catch_up.await_revision(&issue(1), "b", 14));
    }

    #[test]
    fn what_waited_too_long_and_the_oldest_past_the_most_are_let_go() {
        let mut catch_up = CatchUp::default();
        let most = MAX_AWAITED as u64;
        for number in 0..most {
            assert!(catch_up.await_revision(&issue(number), "a", 100 + number));
        }

        // One awaited already takes no other's place; a new one takes the oldest's.
        assert!(catch_up.await_revision(&issue(5), "b", 100 + most));
        assert_eq!(catch_up.awaited.len(), MAX_AWAITED);
        assert!(catch_up.awaited.contains_key(&issue(0)));
        assert!(catch_up.await_revision(&issue(most), "a", 100 + most));
        assert_eq!(catch_up.awaited.len(), MAX_AWAITED);
        assert!(!catch_up.awaited.contains_key(&issue(0)));

        // At the end of its wait, #1 (awaited at 101) goes, and #2 stays a second more.
        assert!(catch_up.await_revision(&issue(most), "a", 101 + AWAITED_SECS));
        assert!(!catch_up.awaited.contains_key(&issue(1)));
        assert!(catch_up.awaited.contains_key(&issue(2)));
    }
}
