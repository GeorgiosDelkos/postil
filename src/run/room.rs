//! Keeping the disk in bounds (docs/design.md, "Keeping the disk in bounds"): at most
//! [`MAX_WORKTREES`] worktrees per repository, and [`FLOOR`] bytes free on their volume. Both
//! are checked on a run's start thread before a worktree is made, so the seconds a delete
//! takes keep no request waiting. Runs check apart, in one window or several: two making
//! worktrees at once can each see room for one, so the cap can be passed by the worktrees
//! being made at that moment, at most `MAX_LIVE - 1` (`log.rs`).
//!
//! Room is made by evicting idle threads, the one whose latest run is oldest first: a thread
//! with no run in any window, not busy in this one, and nothing in its worktree that Postil
//! did not commit, nor anything git ignores that is nowhere else ([`thread::only_here`]).
//! Short of space, a thread first loses its build folders, and its worktree only if that is
//! not enough; over the cap, whole worktrees go. An evicted thread's agent kept in this
//! window is stopped, and its worktree freed; its branch and record stay, and its next run
//! makes the worktree again from the branch. Another window's kept agent for it is not
//! reachable from here: that window starts a fresh agent for the thread's next run.
//!
//! An idle thread is taken under its lock, as an ending is (module docs of `run.rs`, "Threads
//! and locks"): the lock first, then the slots. A launch in this window or another that comes
//! meanwhile cannot take the lock and is refused, as one that comes during an ending is; a
//! review whose next stage comes then stops, saying why. The lock is held only while folders
//! are moved into the trash and the record changed, milliseconds: a held thread lock counts
//! as a live run for the cap of `MAX_LIVE`, so the delete, which takes seconds, comes after.

use std::fmt;
use std::fs::File;
use std::path::Path;

use crate::error::{Error, Result, error_chain};
use crate::run::log::hold_thread_lock;
use crate::run::{Released, Runner};
#[cfg(test)]
use crate::sync::lock;
use crate::thread::{self, State, Thread, Trashed};

/// The most worktrees Postil keeps for one repository: Codex's default (Cursor keeps 20). One
/// Codex report found 61 worktrees holding about 100 GB.
pub(crate) const MAX_WORKTREES: usize = 15;

/// The bytes Postil keeps free on the worktrees' volume: 20 GB. Arbitrary: a few release builds
/// of a Tauri app.
pub(crate) const FLOOR: u64 = 20_000_000_000;

/// The bounds a test sets in place of the real ones: fifteen worktrees take long to make, and
/// the disk a test runs on may have less than [`FLOOR`] free, a developer's or a CI runner's.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestDisk {
    /// The most worktrees, in place of [`MAX_WORKTREES`].
    pub(crate) max_worktrees: Option<usize>,
    /// Measures the free space in place of the volume. Without it a test's volume is not
    /// measured, and counts as having room: a run of the tests must not fail for a full disk.
    pub(crate) free_space: Option<Box<dyn Fn() -> u64 + Send>>,
}

#[cfg(test)]
impl fmt::Debug for TestDisk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TestDisk")
            .field("max_worktrees", &self.max_worktrees)
            .field("free_space", &self.free_space.is_some())
            .finish()
    }
}

/// What came of trying to take a thread for eviction ([`Runner::take_idle`]).
enum Taken {
    /// Idle, and held: its lock is held until this is dropped, so no run starts in it.
    Idle { thread: Box<Thread>, lock: File },
    /// No longer an open thread with a worktree on disk: another window ended, evicted or
    /// forgot it since it was listed. It no longer counts toward the cap.
    Gone,
    /// Not idle, or it could not be checked: kept, for this reason.
    Kept(String),
}

impl fmt::Debug for Taken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Idle { thread, .. } => f.debug_tuple("Idle").field(&thread.id).finish(),
            Self::Gone => f.write_str("Gone"),
            Self::Kept(why) => f.debug_tuple("Kept").field(why).finish(),
        }
    }
}

impl Runner {
    /// Makes room on the disk for the worktree of thread `own`, new or evicted, about to be
    /// made: evicts idle threads (module docs) until the repository's worktrees, `own`'s
    /// counted, fit [`MAX_WORKTREES`], and the volume has [`FLOOR`] free. Space that cannot be
    /// measured counts as enough. Runs on the run's start thread: what it frees is deleted
    /// before it is measured, which takes seconds for a large build folder.
    ///
    /// A run in a worktree already on disk makes no room: it adds no worktree, and a follow-up
    /// that reuses its thread's agent starts on the request thread, where no delete may wait.
    ///
    /// # Errors
    ///
    /// [`Error::TooManyWorktrees`] and [`Error::DiskFull`] when evicting every idle thread is
    /// not enough, naming each thread that was kept and why; as [`thread::all`].
    pub(super) fn free_disk(&self, own: &str) -> Result<()> {
        let Some(home) = self.home.as_deref() else {
            return Ok(());
        };

        let mut others = self.open_worktrees()?;
        others.retain(|other| other.id != own);

        let cap = self.max_worktrees();
        // The others' worktrees and `own`'s.
        let mut over = (others.len() + 1).saturating_sub(cap);
        let short = || self.short_of_disk().is_some();
        let mut kept = Vec::new();
        for other in others {
            if over == 0 && !short() {
                return Ok(());
            }
            // Short of space only: its build folders first, most of a worktree's size, which a
            // build makes again.
            if over == 0 {
                match self.take_idle(home, &other) {
                    Taken::Idle { thread, lock } => {
                        // An error here is met again by the eviction below, whose check names
                        // it as the reason the thread is kept.
                        self.free_build_folders(home, &thread, lock);
                        if !short() {
                            return Ok(());
                        }
                    }
                    Taken::Gone => continue,
                    Taken::Kept(why) => {
                        kept.push(format!("{} ({why})", other.id));
                        continue;
                    }
                }
            }
            // Taken again: the lock was let go for the delete.
            match self.take_idle(home, &other) {
                Taken::Idle { thread, lock } => match self.free_worktree(home, &thread, lock) {
                    Ok(()) => over = over.saturating_sub(1),
                    Err(error) => kept.push(format!("{} ({})", other.id, error_chain(&error))),
                },
                Taken::Gone => over = over.saturating_sub(1),
                Taken::Kept(why) => kept.push(format!("{} ({why})", other.id)),
            }
        }

        if over > 0 {
            return Err(Error::TooManyWorktrees { cap, kept });
        }

        // If this repository has no more idle worktrees to evict and the shared volume is still
        // below `FLOOR`, ask the Site to reclaim build folders / idle worktrees from sibling
        // pooled repositories on the same volume.
        if short() {
            // A run that started goes on making room: nothing stops it.
            self.reclaim_elsewhere(&|| false);
        }

        match self.short_of_disk() {
            Some(free) => Err(Error::DiskFull {
                free,
                floor: FLOOR,
                kept,
            }),
            None => Ok(()),
        }
    }

    /// Evicts build folders and idle worktrees belonging to this repository on behalf of another
    /// repository on the same volume that dropped below [`FLOOR`]. Returns whether the volume now
    /// has at least [`FLOOR`] free (or space could not be measured). `stop` is asked before each
    /// thread's build folders and before its worktree are freed, and when it says so nothing
    /// more is freed and `false` returned: Autopilot paused or turned off takes no further step
    /// ([`Self::make_room_on_disk`]).
    pub(crate) fn evict_idle_for_space(&self, stop: &dyn Fn() -> bool) -> bool {
        let Some(home) = self.home.as_deref() else {
            return true;
        };
        let short = || self.short_of_disk().is_some();
        if !short() {
            return true;
        }

        let Ok(idle) = self.open_worktrees() else {
            return !short();
        };
        for other in idle {
            if !short() {
                return true;
            }

            if stop() {
                return false;
            }

            if let Taken::Idle { thread, lock } = self.take_idle(home, &other) {
                self.free_build_folders(home, &thread, lock);
                if !short() {
                    return true;
                }
            }

            if stop() {
                return false;
            }

            if let Taken::Idle { thread, lock } = self.take_idle(home, &other) {
                // One that cannot be freed is kept: the next is tried.
                drop(self.free_worktree(home, &thread, lock));
            }
        }

        !short()
    }

    /// The bytes free on the worktrees' volume when they are under [`FLOOR`], so that a run
    /// started now would make room first and, finding none, fail ([`Self::free_disk`]);
    /// `None` when there is room, or the space cannot be measured. Measured only: nothing is
    /// freed, so it may be asked on any thread. Autopilot holds its launches while it is
    /// `Some` (issue #368).
    pub(crate) fn short_of_disk(&self) -> Option<u64> {
        let home = self.home.as_deref()?;
        self.free_space(home).filter(|free| *free < FLOOR)
    }

    /// Makes room on the worktrees' volume as a run starting now would ([`Self::free_disk`]):
    /// frees this repository's idle threads, their build folders first, then asks the site to
    /// free the other repositories' on the volume. Takes seconds: for a thread of its own.
    ///
    /// `stop` is asked before each step, here and in the other repositories, and ends the
    /// cleanup when it says so: Autopilot's, which starts this, says so once Autopilot is
    /// paused or turned off, when it takes no further step (issue #372).
    pub(crate) fn make_room_on_disk(&self, stop: &dyn Fn() -> bool) {
        if self.evict_idle_for_space(stop) || stop() {
            return;
        }
        self.reclaim_elsewhere(stop);
    }

    /// Asks the site to free the idle threads of the other repositories on the volume, until
    /// `stop` says to end.
    fn reclaim_elsewhere(&self, stop: &dyn Fn() -> bool) {
        let reclaimer = crate::sync::lock(&self.space_reclaimer).clone();
        if let Some(reclaim) = reclaimer {
            reclaim(self.repo.root(), stop);
        }
    }

    /// The open threads whose worktree is on disk, the one whose latest run is oldest first.
    ///
    /// # Errors
    ///
    /// As [`thread::all`].
    fn open_worktrees(&self) -> Result<Vec<Thread>> {
        let mut threads = thread::all(&self.repo)?;
        threads.retain(|thread| thread.state == State::Open && thread.path.is_dir());
        threads.sort_by_key(|thread| thread.last_run);

        Ok(threads)
    }

    /// Deletes the build folders of idle `thread`, held by `lock`, which is let go before the
    /// delete (module docs). An error leaves them there.
    fn free_build_folders(&self, home: &Path, thread: &Thread, lock: File) {
        let trashed = thread::trash_build_folders(&self.repo, home, thread);
        drop(lock);
        trashed.into_iter().flatten().for_each(Trashed::delete_now);
    }

    /// Evicts idle `thread`, held by `lock`, which is let go before its worktree is deleted
    /// (module docs).
    ///
    /// # Errors
    ///
    /// As [`Self::evict`].
    fn free_worktree(&self, home: &Path, thread: &Thread, lock: File) -> Result<()> {
        let evicted = self.evict(home, thread);
        drop(lock);
        if let Some(trashed) = evicted? {
            trashed.delete_now();
        }

        Ok(())
    }

    /// Thread `other`, taken for eviction when it is idle: not busy in this window (a review
    /// between two stages holds no lock), its lock free (no run in any window), and its
    /// worktree holding nothing freeing would lose ([`thread::check`]). Read again under the
    /// lock: another window may have ended, evicted or forgotten it since it was listed. This
    /// window's slots are asked before the lock too, which would otherwise keep a thread
    /// running here waiting out the lock's patience.
    fn take_idle(&self, home: &Path, other: &Thread) -> Taken {
        let busy_here = || self.thread_busy(&other.id);
        if busy_here() {
            return Taken::Kept("at work in this window".to_owned());
        }

        let lock = match hold_thread_lock(&self.repo.runs_dir(), &other.id) {
            Ok(lock) => lock,
            // Another window's run, or another run of this window making room at once.
            Err(Error::RunElsewhere) => return Taken::Kept("at work in another run".to_owned()),
            Err(error) => return Taken::Kept(error_chain(&error)),
        };

        if busy_here() {
            return Taken::Kept("at work in this window".to_owned());
        }

        let thread = match thread::find(&self.repo, &other.id) {
            Ok(Some(thread)) if thread.state == State::Open && thread.path.is_dir() => thread,
            Ok(_) => return Taken::Gone,
            Err(error) => return Taken::Kept(error_chain(&error)),
        };
        // A merge Postil left under way would keep the worktree here for good: it is taken
        // back, and resolving the conflicts again starts it over on the branch.
        self.drop_merge(&thread, true);
        if let Err(error) = thread::check(&self.repo, home, &thread) {
            return Taken::Kept(error_chain(&error));
        }

        Taken::Idle {
            thread: Box::new(thread),
            lock,
        }
    }

    /// Stops the agent this window keeps in idle `thread`, whose working directory is its
    /// worktree, marks the thread evicted, then moves the worktree into the trash and drops
    /// git's record of it, all while the caller holds its lock. Returns the folder in the
    /// trash, for the caller to delete once the lock is let go.
    ///
    /// Marked first: a quit or a failure between the two leaves a thread marked evicted whose
    /// worktree is still there, which its next run takes back as it is ([`Runner::open_thread`]).
    /// The other order would leave an open thread with no worktree, which its next run could not
    /// tell from one deleted by hand, with work never committed.
    ///
    /// # Errors
    ///
    /// As [`thread::refuse_only_here`] and [`thread::update`], nothing then freed, and as
    /// [`thread::free`], the thread then marked open again.
    fn evict(&self, home: &Path, thread: &Thread) -> Result<Option<Trashed>> {
        thread::refuse_only_here(&self.repo, home, thread)?;

        let released = {
            let mut slots = self.slots();
            if slots
                .by_thread
                .get(&thread.id)
                .is_some_and(super::Slot::busy)
            {
                return Err(Error::TurnRunning);
            }
            slots
                .by_thread
                .remove(&thread.id)
                .map_or_else(Released::default, |mut slot| slot.release())
        };
        // Dropping the agent waits for its process, so after the slots' lock.
        drop(released);
        thread::update(&self.repo, &thread.id, |stored| {
            stored.state = State::Evicted;
        })?;

        // Open again only while its worktree is there: one moved to the trash before git's
        // record could be dropped stays evicted, and its next run makes it again. Re-run `free`
        // (not `free_checked`) after `drop(released)` so `check_place` and dirty-tree safety
        // catch anything the kept agent wrote while exiting.
        thread::free(&self.repo, home, thread).inspect_err(|_| {
            if thread.path.is_dir() {
                drop(thread::update(&self.repo, &thread.id, |stored| {
                    stored.state = State::Open;
                }));
            }
        })
    }

    /// [`MAX_WORKTREES`], or what a test set.
    #[cfg_attr(
        not(test),
        expect(clippy::unused_self, reason = "a test sets the cap on the runner")
    )]
    fn max_worktrees(&self) -> usize {
        #[cfg(test)]
        if let Some(cap) = lock(&self.test_disk).max_worktrees {
            return cap;
        }
        MAX_WORKTREES
    }

    /// The free space on the worktrees' volume ([`thread::available_space`]), or what a test
    /// measures.
    fn free_space(&self, home: &Path) -> Option<u64> {
        #[cfg(test)]
        {
            let _ = home;
            return lock(&self.test_disk)
                .free_space
                .as_ref()
                .map(|measure| measure());
        }
        #[cfg(not(test))]
        thread::available_space(&self.repo, home)
    }

    /// Sets the bounds the next runs keep, in place of the real ones.
    #[cfg(test)]
    pub(crate) fn set_test_disk(&self, disk: TestDisk) {
        *lock(&self.test_disk) = disk;
    }
}
