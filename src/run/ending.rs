//! Ending and forgetting threads (docs/design.md, "Ending a thread"): Apply and Discard, the
//! ask and the analysis whose thread ends with its run, and the runs and threads that go with
//! their last note. Each takes the thread's lock first and the slots after, and only while the
//! thread is not busy in this window (module docs of `run.rs`, "Threads and locks").

use std::fs;
use std::sync::Arc;

use crate::analysis;
use crate::error::{Error, Result, error_chain};
use crate::notes;
use crate::run::log::{
    Run, held_threads, hold_thread_lock, read_header, remove_thread_lock, run_numbers,
};
use crate::run::{Held, Runner, Slot};
use crate::thread::{self, Mode, State, Thread};

/// How the engineer ends a thread (docs/design.md, "Ending a thread").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ending {
    /// Writes the thread's changes into the engineer's working tree (strict all-or-nothing).
    Apply,
    /// Writes the thread's changes using `git apply --3way` to merge overlapping local edits.
    ApplyThreeWay,
    /// Ends it with nothing applied.
    Discard,
}

impl Runner {
    /// Ends the open thread `id` as `ending` says (docs/design.md, "Ending a thread"), and
    /// frees its worktree: renamed into the trash and deleted in the background. Its branch
    /// stays, until the thread's last note is deleted.
    ///
    /// Holds the thread's lock throughout, so no run, in this window or another, works in the
    /// worktree meanwhile, and reads the thread only once it holds it. First checks that the
    /// worktree holds nothing Postil did not commit, and that its branch is at the commit
    /// Postil left or past it (a commit the engineer made there). Apply writes the branch's
    /// changes, from the commit the thread started at to the worktree's commit, into the
    /// engineer's working tree, uncommitted, all or nothing. The thread's kept agent is stopped
    /// once the check passes, and for Apply once the changes are written. The thread is marked
    /// ended before its worktree is freed: a free that fails then leaves an ended thread, whose
    /// worktree goes with its last note, and never an open one whose changes were applied already,
    /// which a second Apply would write again, unless the record itself cannot be written: the
    /// thread then stays open, and the error ([`Error::AppliedNotRecorded`]) says the changes were
    /// applied, and why.
    ///
    /// # Errors
    ///
    /// [`Error::NoHome`] without Postil's home; [`Error::TurnRunning`] while one of its runs
    /// is under way in this window, its review is between two stages, or its worktree is
    /// being made, and [`Error::RunElsewhere`] while another window runs one;
    /// [`Error::BadRequest`] when there is no open thread `id`, or for Apply on a thread that
    /// only reads; [`Error::ThreadChanged`] when the check fails; [`Error::ApplyConflict`] when
    /// the changes do not fit the working tree, which then stays as it was; as
    /// [`thread::update`]; and as [`thread::free`], once the thread is marked ended.
    pub(crate) fn end_thread(&self, id: &str, ending: Ending) -> Result<()> {
        let home = self.home.as_deref().ok_or(Error::NoHome)?;
        // While the thread is busy in this window, its run holds the thread's lock, or a
        // review between two stages is about to take it from the reader thread: either would
        // read as another window's. Not busy, nothing in this window takes that lock until
        // this request is answered (only a request starts a run in an idle thread), so the
        // slots are free to take again under it below.
        if self.thread_busy(id) {
            return Err(Error::TurnRunning);
        }
        let _lock = hold_thread_lock(&self.repo.runs_dir(), id)?;
        let thread = match thread::find(&self.repo, id)? {
            // An evicted thread has its changes on its branch, and no worktree to check.
            Some(thread) if matches!(thread.state, State::Open | State::Evicted) => thread,
            Some(_) => return Err(Error::BadRequest(format!("thread {id} already ended"))),
            None => return Err(Error::BadRequest(format!("there is no thread {id}"))),
        };
        let applying = matches!(ending, Ending::Apply | Ending::ApplyThreeWay);
        if applying && thread.mode == Mode::Read {
            return Err(Error::BadRequest(format!(
                "thread {id} only reads: it has no changes to apply"
            )));
        }
        thread::check_place(&self.repo, home, &thread)?;
        let tip = thread::check(&self.repo, home, &thread)?;
        if applying {
            let patch = self.repo.patch(&thread.fork, &tip)?;
            let apply_res = if ending == Ending::ApplyThreeWay {
                self.repo.apply_three_way(&patch)
            } else {
                self.repo.apply(&patch)
            };
            apply_res.map_err(|error| match error {
                Error::Git { stderr, .. } => Error::ApplyConflict { stderr },
                error => error,
            })?;
        }
        let released = self
            .slots()
            .by_thread
            .remove(id)
            .map_or(Held::None, |mut slot| slot.release());
        // Dropping the agent waits for its process, so after the lock.
        drop(released);
        let ended = thread::update(&self.repo, id, |stored| {
            // Applied, the engineer's commits past Postil's are in their working tree, and
            // the branch may go with the thread's note. Discarded, they are nowhere else:
            // the tip stays Postil's, so deleting the note keeps a branch past it.
            if applying {
                stored.tip = tip;
            }
            stored.state = match ending {
                Ending::Apply | Ending::ApplyThreeWay => State::Applied,
                Ending::Discard => State::Discarded,
            };
        })
        // The changes are in the working tree already: the error says so, not only why.
        .map_err(|error| {
            if applying {
                Error::AppliedNotRecorded {
                    thread: id.to_owned(),
                    source: Box::new(error),
                }
            } else {
                error
            }
        })
        .and_then(|()| thread::free_checked(&self.repo, home, &thread))
        .map(|trashed| {
            if let Some(trashed) = trashed {
                trashed.delete_later();
            }
        });
        if ended.is_ok() {
            // The thread is Applied or Discarded and can never run again: clean up its lock file
            // while still holding `_lock` so `live_threads` does not scan dead lock files.
            remove_thread_lock(&self.repo.runs_dir(), id);
        }
        (self.notify)();
        ended
    }

    /// Ends, with nothing applied, every open or evicted thread that only reads and started
    /// from a run carrying note `id`: what resolving an ask does before the note is marked
    /// resolved, so its worktree is freed (docs/review-assist.md, "Where read-only agents run").
    /// A change note has no such thread, and nothing is done. Reads the record, and the header
    /// of each such thread's first run.
    ///
    /// # Errors
    ///
    /// As [`Runner::end_thread`]: [`Error::TurnRunning`] while a run of the thread is under
    /// way in this window and [`Error::RunElsewhere`] while another window's is, which keeps a
    /// live ask from being resolved (decided 2026-11-26); and as [`thread::all`].
    pub(crate) fn end_ask(&self, id: &str) -> Result<()> {
        let dir = self.repo.runs_dir();
        for thread in thread::all(&self.repo)? {
            let ends = thread.mode == Mode::Read
                && matches!(thread.state, State::Open | State::Evicted)
                && read_header(&dir.join(format!("{}.jsonl", thread.id)))
                    .is_ok_and(|header| header.notes.iter().any(|note| note == id));
            if ends {
                self.end_thread(&thread.id, Ending::Discard)?;
            }
        }
        Ok(())
    }

    /// When `run`, in `thread`, has ended in a thread that only reads and none of its notes is
    /// left (an ask deleted while it ran), deletes its log and forgets the thread now, as the
    /// delete would have had the run been over: the thread ends when the run does (decided
    /// 2026-11-26). Called wherever a run ends, once no slots guard is held: after an agent's
    /// event, after a Stop, and at the end of the start thread (a worktree that could not be
    /// made, a Stop while it was, an agent that did not start). A run that ends inside
    /// [`Runner::launch`] (its thread could not be placed, or no start thread could be
    /// spawned) goes at the next delete instead, as any run does.
    ///
    /// It runs on the agent's reader thread and the start thread too, where no request waits:
    /// forgetting takes the thread's lock and then the slots, as eviction does on a start
    /// thread (module docs, "Threads and locks"). Between the end being logged, which releases
    /// the thread's lock, and this cleanup, a request may start a follow-up in the thread: the
    /// thread is then busy, so forgetting leaves it, and that follow-up's own end comes back
    /// here. A follow-up asked for once forgetting holds the lock is refused, as during an
    /// ending. An error is left for the next delete, which tries again and reports it.
    pub(super) fn forget_deleted_ask(&self, run: &Run, thread: &Thread) {
        let notes = {
            let state = run.state();
            // An analysis carries no notes, and its thread ends with it
            // ([`Runner::end_analysis_thread`]).
            if thread.mode != Mode::Read || state.live() || state.header.analysis.is_some() {
                return;
            }
            state.header.notes.clone()
        };
        if notes.is_empty() {
            return;
        }
        let Ok(left) = notes::ids(&self.repo) else {
            return;
        };
        if notes.iter().all(|note| !left.contains(note)) {
            drop(self.delete_runs_without_notes());
        }
    }

    /// When `run`, in `thread`, is an analysis run that has ended, ends its thread
    /// (docs/review-assist.md, "Where read-only agents run"): lets its agent go, frees the
    /// worktree and deletes the branch ([`thread::forget`]), marks the thread discarded, and
    /// removes its lock file, which every count of live runs would try for as long as it
    /// stays. The record stays, with the commit the run started from, which an update compares
    /// the files with, until the run's log goes ([`Runner::delete_runs_without_notes`]). The
    /// slot goes last, once all that is done: a thread that cannot be ended (its lock held
    /// elsewhere, edits the undo could not put back) keeps its slot, so the run, which says
    /// why, is still the one this window shows. Called wherever a run ends, beside
    /// [`Runner::forget_deleted_ask`] and with no slots guard held: takes the thread's lock,
    /// then the slots, as forgetting a thread does; the thread is not busy once its only run
    /// ended, since an analysis takes no follow-up.
    pub(super) fn end_analysis_thread(&self, run: &Run, thread: &Thread) {
        {
            let state = run.state();
            if state.header.analysis.is_none() || state.live() {
                return;
            }
        }
        let Some(home) = self.home.as_deref() else {
            return;
        };
        let dir = self.repo.runs_dir();
        let ended = (|| {
            let lock = hold_thread_lock(&dir, &thread.id)?;
            let released = self
                .slots()
                .by_thread
                .get_mut(&thread.id)
                .map_or(Held::None, Slot::release);
            // Dropping the agent waits for its process, so after the slots' lock.
            drop(released);
            // Read again under the lock, as ending a thread does.
            let stored = thread::find(&self.repo, &thread.id)?
                .filter(|stored| matches!(stored.state, State::Open | State::Evicted));
            if let Some(stored) = stored {
                thread::forget(&self.repo, home, &stored)?;
                thread::update(&self.repo, &thread.id, |stored| {
                    stored.state = State::Discarded;
                })?;
            }
            // Removed while it is held, as a new thread whose worktree failed removes its own.
            remove_thread_lock(&dir, &thread.id);
            drop(lock);
            Ok::<_, Error>(())
        })();
        match ended {
            Ok(()) => drop(self.slots().by_thread.remove(&thread.id)),
            Err(error) => {
                run.state().problem.get_or_insert(format!(
                    "the analysis's thread could not be ended, and its worktree stays: {}",
                    error_chain(&error)
                ));
                (self.notify)();
            }
        }
    }

    /// Deletes the log of every run none of whose notes is left: a run goes with its last
    /// note (docs/design.md, "Runs"). This window's live run is kept; it goes at a later delete
    /// once over. A run another window is running loses its log the same way; that window keeps
    /// writing to the deleted file, and once the run ends it shows there as the latest run until
    /// the project is reopened, and in no list.
    ///
    /// The notes are read after the logs are listed. A log is created only once its notes are
    /// saved (`send` reads them for the prompt first), so every listed log's notes are seen:
    /// another window's new note keeps its new run. (Ids are never given twice, `nextId`; a
    /// hand edit may reuse one, and the same holds for it.)
    ///
    /// An analysis run carries no notes: its log goes once the run is over, in every window
    /// (its thread's lock is free), and no diagram of the analysis names it
    /// (`analysis::runs_named`): one that stored nothing, or whose diagrams were all replaced
    /// or deleted. Its thread's record goes with it, below.
    ///
    /// Then forgets every thread whose first run's log is gone and that is not busy in this
    /// window ([`Runner::forget_threads`]): takes its lock, stops its kept agent, frees its
    /// worktree, and deletes its branch while it is at Postil's last commit.
    ///
    /// # Errors
    ///
    /// [`Error::ReadRun`] when the runs directory cannot be listed, as [`notes::ids`] for the
    /// review file, [`Error::WriteRun`] when a log cannot be removed. Some logs may be removed
    /// by then; the rest are tried again at the next delete. Then as
    /// [`Runner::forget_threads`], once the logs are removed.
    pub(crate) fn delete_runs_without_notes(&self) -> Result<()> {
        let dir = self.repo.runs_dir();
        let numbers = run_numbers(&dir).map_err(|source| Error::ReadRun {
            path: dir.clone(),
            source,
        })?;
        let left = notes::ids(&self.repo)?;
        // An analysis run under way in any window holds its thread's lock, whose id is the
        // run's; no diagram names it until its merge. Read before the diagrams: a run not live
        // here has ended, so its merge is saved and the read below sees it. Either that cannot
        // be read keeps every analysis log.
        let running = held_threads(&dir).ok();
        let named = running
            .as_ref()
            .and_then(|_| analysis::runs_named(&self.repo).ok());
        // Read once: the slots are not held while logs are read, so the agents' events, which
        // need them, are never kept waiting on the disk.
        let live = self.live();
        let pipeline_ids = self.pipeline_run_ids();
        let mut deleted = Vec::new();
        for number in numbers {
            let id = format!("R{number}");
            if live.iter().any(|(run, _)| *run == id) || pipeline_ids.contains(&id) {
                continue;
            }
            let file = dir.join(format!("{id}.jsonl"));
            // A log that cannot be read names no notes this check can see: it is left alone,
            // and the panel says what is wrong with it.
            let Ok(header) = read_header(&file) else {
                continue;
            };
            // An analysis carries no notes: its log stays while its run is under way, in any
            // window, and then while a stored diagram names it, as their record.
            let kept = match &header.analysis {
                Some(_) => {
                    running
                        .as_ref()
                        .is_some_and(|running| running.contains(&header.id))
                        || named
                            .as_ref()
                            .is_none_or(|named| named.contains(&header.id))
                }
                None => header.notes.iter().any(|note| left.contains(note)),
            };
            if kept {
                continue;
            }
            match fs::remove_file(&file) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => return Err(Error::WriteRun { path: file, source }),
            }
            deleted.push(id);
        }
        {
            let mut slots = self.slots();
            let gone = |run: &Option<Arc<Run>>| {
                run.as_ref()
                    .is_some_and(|run| deleted.contains(&run.state().header.id))
            };
            if gone(&slots.latest) {
                // Not the newest log on disk: that one may be another thread's live run, read
                // without its lock as unfinished.
                slots.latest = slots.newest_live();
            }
            for slot in slots.by_thread.values_mut() {
                if gone(&slot.run) {
                    slot.run = None;
                }
            }
        }
        let forgotten = self.forget_threads();
        (self.notify)();
        forgotten
    }

    /// Forgets every thread whose first run's log is gone: frees its worktree, deletes its
    /// branch, and removes it from the record, and its lock file. Stops a kept agent that works
    /// in one. Only for a thread not busy in this window: holds its lock, then takes the slots,
    /// which is safe only while no run of this window can take that lock meanwhile. A thread
    /// whose lock another window's run holds is kept, and the next delete tries again; so is
    /// one whose follow-up still runs here when its first log went.
    ///
    /// Each thread goes through [`thread::forget`], which keeps what is not Postil's to delete:
    /// work Postil did not commit, a branch past Postil's commit or checked out, and any
    /// branch outside `postil/`.
    ///
    /// # Errors
    ///
    /// As [`thread::all`], [`thread::forget`] and [`thread::remove`]. A thread that fails one
    /// of them stays in the record, and is tried again at the next delete.
    fn forget_threads(&self) -> Result<()> {
        let Some(home) = self.home.as_deref() else {
            return Ok(());
        };
        let dir = self.repo.runs_dir();
        let gone: Vec<Thread> = thread::all(&self.repo)?
            .into_iter()
            .filter(|thread| !dir.join(format!("{}.jsonl", thread.id)).exists())
            .collect();
        let mut held = Vec::new();
        for thread in gone {
            // A thread busy in this window waits for a delete after it is done: its run holds
            // the thread's lock, or is about to. Not busy, no run of this window takes that
            // lock until this request is answered (module docs, "Threads and locks").
            if self.thread_busy(&thread.id) {
                continue;
            }
            match hold_thread_lock(&dir, &thread.id) {
                Ok(lock) => held.push((thread, lock)),
                // Another window's run works there; the next delete tries again.
                Err(Error::RunElsewhere) => {}
                Err(error) => return Err(error),
            }
        }
        if held.is_empty() {
            return Ok(());
        }
        let released: Vec<Held> = {
            let mut slots = self.slots();
            held.iter()
                .filter_map(|(thread, _)| slots.by_thread.remove(&thread.id))
                .map(|mut slot| slot.release())
                .collect()
        };
        // Dropping the agents waits for their processes, so after the lock.
        drop(released);
        let mut first_error = None;
        let mut removed = Vec::new();
        let mut locks = Vec::new();
        for (thread, lock) in held {
            locks.push(lock);
            // In any state: an ended thread whose free failed still has its worktree, which
            // keeps the branch checked out.
            // A commit the engineer made past Postil's is on the thread's branch (`free` checks
            // the worktree has it checked out), which then stays: it is the engineer's work
            // now. The thread is forgotten and the branch is not, so no delete is refused for
            // good. Only uncommitted work in the worktree keeps the thread, which `free`
            // refuses to delete.
            match thread::forget(&self.repo, home, &thread) {
                Ok(()) => removed.push(thread.id),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        thread::remove(&self.repo, &removed)?;
        for id in &removed {
            remove_thread_lock(&dir, id);
        }
        // Released only now, so no window starts a run in a thread being forgotten.
        drop(locks);
        first_error.map_or(Ok(()), Err)
    }
}
