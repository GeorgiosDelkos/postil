//! The queue of Autopilot's plans that wait for a slot, the quota or a resume, retried at the
//! Hub scheduler's ticks.

use std::path::Path;
use std::sync::TryLockError;

use crate::autopilot::{self, AutopilotOutcome, AutopilotRecord, AutopilotRule};
use crate::hub::HubItem;
use crate::site::Site;

impl Site {
    /// Retries the queued Autopilot plans: those deferred for a slot or the quota
    /// (`DeferredConcurrency` / `DeferredQuota`), now that one may have freed up, and those a
    /// rule matched while Autopilot was paused. Nothing is retried while it is off or paused.
    /// Returns whether plans still wait and Autopilot is on to retry them; also when they
    /// wait behind a launch under way, which this does not wait for.
    /// Pre-fetches signed-in GitHub users and missing CI failure excerpts for queued Autopilot
    /// plans before taking `autopilot_lock`. Returns `false` if the window is closing.
    fn prefetch_pending_autopilot_context(&self, fixes_ci: bool) -> bool {
        for (repo, host) in self.autopilot.pending_authorship_hosts(fixes_ci) {
            if self.is_closing() {
                return false;
            }
            self.autopilot
                .cached_gh_user(&self.agents, Path::new(&repo), &host);
        }
        for queued in self.autopilot.pending_ci_items() {
            if self.is_closing() {
                return false;
            }
            let current = self
                .hub
                .find_item(&queued.repo_path, queued.kind, queued.number)
                .unwrap_or(queued);
            autopilot::fetch_ci_failure_excerpt_sync(&self.agents, &self.hub, &current);
        }
        true
    }

    pub(in crate::site) fn drain_pending_autopilot(&self) -> bool {
        self.drain_pending_each(|| {})
    }

    #[cfg(test)]
    pub(in crate::site) fn drain_pending_with_hook(&self, mut after_each: impl FnMut()) -> bool {
        self.drain_pending_each(&mut after_each)
    }

    fn drain_pending_each(&self, mut after_each: impl FnMut()) -> bool {
        if self.is_closing() {
            return false;
        }

        // Skip spawning `gh` pre-fetch subprocesses when Autopilot is disabled or paused.
        let initial_settings = self.current_settings();
        if !initial_settings.autopilot().enabled || self.autopilot.is_paused() {
            return false;
        }

        let fixes_ci = initial_settings.autopilot().auto_fix_my_failing_ci;
        if !self.prefetch_pending_autopilot_context(fixes_ci) {
            return false;
        }

        // Not waited for: a launch under way holds it while `gh` fetches a pull request, and
        // this runs on the Hub's scheduler thread, which would start no sync meanwhile. What
        // waits is retried on the scheduler's next tick.
        let _guard = match self.autopilot_lock.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return self.autopilot.has_pending(),
        };

        if self.is_closing() {
            return false;
        }

        let settings = self.current_settings();
        let ap = settings.autopilot();
        if !ap.enabled || self.autopilot.is_paused() {
            return false;
        }

        // Retried where they wait: only what launches or is let go leaves the queue
        // (`settle_pending`), so the queue never reads empty meanwhile (#346).
        let mut pending = self.autopilot.pending_entries();
        // The fixes first, for the reviews that wait for them, as in a batch of events.
        pending.sort_by_key(|entry| entry.plan.rule != AutopilotRule::FixFailingCi);
        if pending.is_empty() {
            return false;
        }

        let waited = pending.len();
        let mut room = self.launch_room(ap);
        let mut changed = false;
        let mut stopped = false;
        for entry in pending {
            // Closing, turned off, or paused while this drain launched: what is left stays
            // queued, on disk, so shutdown or turning Autopilot off never launches or drops
            // queued Autopilot work (#352).
            let settings = self.current_settings();
            let ap = settings.autopilot();
            if self.is_closing() || !ap.enabled || self.autopilot.is_paused() {
                stopped = true;
                break;
            }

            room.max = usize::from(ap.max_concurrent_pipelines.clamp(1, 4));

            // The queue holds the item as it was when deferred. Launch on what the Hub holds
            // now, and drop a plan whose repository is no longer monitored, or whose item is
            // gone (closed, merged) or no longer calls for it
            // ([`autopilot::pending_still_applies`]). A drop is recorded, so the history does
            // not end on a deferral that will never launch.
            let item = match self.pending_item_now(&entry, ap) {
                Ok(item) => item,
                Err(detail) => {
                    if self.autopilot.settle_pending(&entry) {
                        self.autopilot.record(
                            &entry.item,
                            AutopilotRecord {
                                rule: entry.plan.rule,
                                outcome: AutopilotOutcome::DroppedPending,
                                detail: detail.to_owned(),
                                pipeline_id: None,
                            },
                        );
                        changed = true;
                    }
                    continue;
                }
            };
            // Authorship-gated plans queued until the signed-in user was known: asked again before
            // the lock (at most every few minutes, `cached_gh_user`), read here from what that
            // found, and left queued while it is still not.
            if let Some(skip) = autopilot::not_mine(entry.plan.rule, &item) {
                let me = crate::github::url_host(&item.url)
                    .and_then(|host| self.autopilot.known_gh_user(host));
                match autopilot::authorship(&item, me.as_deref()) {
                    autopilot::Authorship::Mine => {}
                    autopilot::Authorship::Theirs => {
                        if self.autopilot.settle_pending(&entry) {
                            self.autopilot.record(&item, skip);
                            changed = true;
                        }
                        continue;
                    }
                    autopilot::Authorship::Unknown => continue,
                }
            }

            // A plan that waits on is queued again by the launch, its place and its time kept;
            // one launched, passed over or failed leaves the queue.
            changed |= self.try_launch_queued(&entry, &item, &settings, &mut room);
            self.autopilot.settle_pending(&entry);
            after_each();
        }

        if changed || self.autopilot.pending_len() != waited {
            (self.signals.hub)();
        }

        !stopped && self.autopilot.has_pending()
    }

    /// The item a queued plan `entry` launches on: as the Hub holds it now, or as it was queued
    /// when the Hub cannot say (no snapshot yet, or a full list left it out); or why the plan is
    /// dropped: its repository is no longer monitored, or its item is gone or no longer calls
    /// for it ([`autopilot::pending_still_applies`]: its rule turned off, a label to ignore).
    fn pending_item_now(
        &self,
        entry: &autopilot::PendingAutopilot,
        ap: &crate::settings::AutopilotSettings,
    ) -> std::result::Result<HubItem, &'static str> {
        let queued = &entry.item;
        if !self.hub.is_monitored(&queued.repo_path) {
            return Err("Dropped: the repository is no longer monitored");
        }

        let now = if self.hub.has_snapshot(&queued.repo_path) {
            match self
                .hub
                .find_item(&queued.repo_path, queued.kind, queued.number)
            {
                Some(now) => now,
                // Missing only because a full list (the newest 101) left it out: it may be
                // open still, so it goes as it was when deferred, as with no snapshot.
                None if self.hub.may_be_past_the_end(&queued.repo_path, queued) => queued.clone(),
                None => return Err("Dropped: the item is gone or no longer calls for this"),
            }
        } else {
            queued.clone()
        };

        if autopilot::pending_still_applies(entry, &now, ap, self.draft_opened_here(&now)) {
            Ok(now)
        } else {
            Err("Dropped: the item is gone or no longer calls for this")
        }
    }
}
