//! Ending and forgetting threads (docs/design.md, "Ending a thread"): Apply and Discard, the
//! ask and the analysis whose thread ends with its run, and the runs and threads that go with
//! their last note. Each takes the thread's lock first and the slots after, and only while the
//! thread is not busy in this window (module docs of `run.rs`, "Threads and locks").

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::Path;
use std::sync::Arc;

use serde::Serialize;

use crate::analysis;
use crate::error::{Error, Result, error_chain};
use crate::notes;
use crate::panics;
use crate::repo::{Clashes, Repo};
use crate::run::events::undo_if_live;
use crate::run::log::{
    Entry, Header, Run, cannot_read, held_threads, hold_thread_lock, log_file, read_header,
    remove_log, remove_thread_lock, run_number, run_numbers,
};
use crate::run::pipeline::PipelineStatus;
use crate::run::{Released, Runner, Slot};
use crate::sync::lock;
use crate::thread::{self, Mode, State, Thread};

/// Summary of finished work items and on-disk artifacts removed by a cleanup request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkCleanupReport {
    pub(crate) removed_pipelines: usize,
    pub(crate) removed_threads: usize,
    pub(crate) removed_runs: usize,
    pub(crate) freed_bytes: u64,
    pub(crate) kept_unapplied: usize,
    /// The finished asks kept: an ask's thread stays open, to ask on, until the engineer
    /// deletes it, so Clear names them rather than leave a toast that says nothing was there
    /// (issue #364). The owner decided Clear keeps them: removing them would delete the
    /// engineer's ask notes.
    pub(crate) kept_asks: usize,
    /// The finished threads kept, as their worktrees hold what is nowhere else
    /// ([`thread::only_here`]).
    pub(crate) kept_only_here: usize,
    /// The ids of the run logs removed, sorted: the page stops asking for them at once, before
    /// it reads the run list again (issue #341).
    pub(crate) deleted_runs: Vec<String>,
}

impl WorkCleanupReport {
    /// Counts the run logs `deleted`, which held `bytes`.
    fn count_runs(&mut self, deleted: &[String], bytes: u64) {
        self.removed_runs = deleted.len();
        self.freed_bytes = self.freed_bytes.saturating_add(bytes);
        self.deleted_runs = deleted.to_vec();
        self.deleted_runs.sort();
    }
}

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

/// Why a work item is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Removal {
    /// The engineer deletes it, whatever it holds that Postil can keep for them no longer.
    Asked,
    /// Its pull request was merged from here: its commits are GitHub's.
    Merged,
    /// Its pull request or issue was closed: only what is safe to lose goes.
    Tidying,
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
    /// Returns the files that clash, which only [`Ending::ApplyThreeWay`] leaves.
    ///
    /// # Errors
    ///
    /// [`Error::NoHome`] without Postil's home; [`Error::TurnRunning`] while one of its runs
    /// is under way in this window, its review is between two stages, or its worktree is
    /// being made, and [`Error::RunElsewhere`] while another window runs one;
    /// [`Error::BadRequest`] when there is no open thread `id`, or for Apply on a thread that
    /// only reads or left no commit; [`Error::ThreadChanged`] when the check fails;
    /// [`Error::ApplyConflict`] when the changes do not fit the working tree, which then stays
    /// as it was; as [`thread::update`]; and as [`thread::free`], once the thread is marked
    /// ended.
    pub(crate) fn end_thread(&self, id: &str, ending: Ending) -> Result<Clashes> {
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

        if self.thread_busy(id) {
            return Err(Error::TurnRunning);
        }

        let thread = match thread::find(&self.repo, id)? {
            // An evicted thread has its changes on its branch, and no worktree to check.
            Some(thread) if !thread.state.ended() => thread,
            Some(_) => return Err(Error::BadRequest(format!("thread {id} already ended"))),
            None => return Err(Error::BadRequest(format!("there is no thread {id}"))),
        };

        let applying = ending != Ending::Discard;
        if applying && thread.mode == Mode::Read {
            return Err(Error::BadRequest(format!(
                "thread {id} only reads: it has no changes to apply"
            )));
        }

        thread::check_place(&self.repo, home, &thread)?;
        if !applying {
            // Discarding throws the thread's work away, a merge Postil left under way with it.
            self.drop_merge(&thread, false);
        }

        let tip = thread::check(&self.repo, home, &thread)?;
        // The commit it started from: there is nothing to write, and ending it as applied
        // would say there was. Discard ends it.
        if applying && tip == thread.fork {
            return Err(Error::BadRequest(format!(
                "thread {id} left no commit: it has no changes to apply, discard it to end it"
            )));
        }

        let clashed = match ending {
            Ending::Apply => self
                .repo
                .apply(&thread.fork, &tip)
                .map(|()| Clashes::default()),
            Ending::ApplyThreeWay => self.repo.apply_three_way(&thread.fork, &tip),
            Ending::Discard => Ok(Clashes::default()),
        }
        .map_err(|error| match error {
            Error::Git { stderr, .. } => Error::ApplyConflict {
                stderr,
                behind: !self.repo.is_ancestor(&thread.fork, "HEAD").unwrap_or(true),
            },
            error => error,
        })?;

        // Only now that nothing refuses the ending: the check tells of a thread that stays.
        self.stop_own_check(id);
        let released = self.slots().remove(id);
        // Dropping the agent waits for its process, so after the lock.
        drop(released);

        let (state, status) = if applying {
            (State::Applied, PipelineStatus::Completed)
        } else {
            (State::Discarded, PipelineStatus::Stopped)
        };
        let ended = thread::update(&self.repo, id, |stored| {
            // Applied, the engineer's commits past Postil's are in their working tree, and
            // the branch may go with the thread's note. Discarded, they are nowhere else:
            // the tip stays Postil's, so deleting the note keeps a branch past it.
            if applying {
                stored.tip = tip;
            }
            stored.state = state;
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
            self.resolve_decision_status(id, status);
            self.answer_autopilot(id);
        }

        // A pipeline's thread ended is a change of the Hub's, which shows its item's lane by
        // its thread: one discarded over the API, in another repository's runner, would
        // otherwise keep offering Retry there until a reload (issue #376).
        if ended.is_ok() && lock(&self.pipelines).contains_key(id) {
            self.pipeline_changed();
        } else {
            (self.notify)();
        }

        ended.map(|()| clashed)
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
                && !thread.state.ended()
                && read_header(&log_file(&dir, &thread.id))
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
            if thread.mode != Mode::Read
                || state.live()
                || state.header.analysis.is_some()
                || state.header.plan.is_some()
            {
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
            drop(self.delete_runs_without_notes(None));
        }
    }

    /// Fails `run`, of `thread`, and its pipeline's stage, after work on it panicked, saying
    /// `problem` ([`Runner::end_run_after_panic`]).
    pub(super) fn end_after_panic(&self, run: &Arc<Run>, thread: &Thread, problem: &str) {
        self.end_run_after_panic(run, &thread.id, Some(thread), problem);

        let run_id = run.state().header.id.clone();
        let fail = || self.fail_pipeline_run(&thread.id, &run_id, problem.to_owned());
        drop(panics::catch(fail));
        drop(panics::catch(|| (self.notify)()));
    }

    /// Leaves `thread`'s worktree as the end of `run`'s turn does, for a run that ends without its
    /// agent saying so: what a run that may only read changed is undone, and the snapshot after
    /// any other is taken. Called once its agent is gone and before its end is logged, which lets
    /// go of the thread. A panic in either stops neither the other nor the caller, which still
    /// has to end the run.
    pub(super) fn settle_worktree(&self, run: &Run, thread: &Thread) {
        drop(panics::catch(|| undo_if_live(self, run, thread)));
        drop(panics::catch(|| self.record_end_snapshot(run, thread)));
    }

    /// Takes thread `id` out of the record when `run`, live and its first, never got a worktree.
    /// One that is on disk all the same keeps its thread, by which the engineer can discard it.
    fn drop_unmade_thread(&self, run: &Run, id: &str) {
        let first = {
            let state = run.state();
            state.live() && state.header.id == id
        };
        // A record that cannot be read may be of a thread with work: it stays.
        let unmade = || {
            thread::find(&self.repo, id)
                .is_ok_and(|thread| thread.is_none_or(|thread| !thread.path.exists()))
        };
        if first && unmade() {
            self.drop_new_thread(id);
        }
    }

    /// Fails `run`, of thread `id`, after work on it panicked, saying `problem`: nothing else
    /// would end it, and it would hold its thread and its agent for ever. `thread` is its record,
    /// once it has one. Does what a turn that fails does: the agent goes before the run's end lets
    /// another into the worktree. Called with no lock held, on the thread that caught the panic.
    /// Each step runs whatever becomes of the others, as the panic may have come from one of them.
    pub(super) fn end_run_after_panic(
        &self,
        run: &Arc<Run>,
        id: &str,
        thread: Option<&Thread>,
        problem: &str,
    ) {
        let step = |step: &dyn Fn()| drop(panics::catch(step));

        // The thread as its slot has it, once its worktree was there for the run to work in: one
        // made again is at another commit than the caller's record says.
        let worked_in = panics::catch(|| {
            let (released, thread) = {
                let mut slots = self.slots();
                let slot = slots.by_thread.get_mut(id).filter(|slot| slot.holds(run))?;
                let thread = (!slot.making).then(|| slot.thread.clone());
                slot.chain = None;
                slot.making = false;
                (slot.release(), thread)
            };
            // Its thread is told all the same when ending the agent is what panics.
            drop(panics::catch(|| drop(released)));

            thread
        });

        // Both while the run is live, and so holds the thread's lock.
        if let Ok(Some(thread)) = worked_in {
            self.settle_worktree(run, &thread);
        } else {
            step(&|| self.drop_unmade_thread(run, id));
        }

        step(&|| {
            run.record(Entry::Failed {
                error: problem.to_owned(),
            });
        });

        let run_id = run.state().header.id.clone();
        step(&|| self.request_closed(id, &run_id, None));
        if let Some(thread) = thread {
            step(&|| self.forget_deleted_ask(run, thread));
            step(&|| self.end_analysis_thread(run, thread));
        }

        step(&|| self.finish_plan_run(run));
        step(&|| (self.notify)());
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
            let mut state = run.state();
            if (state.header.analysis.is_none() && state.header.plan.is_none())
                || state.live()
                || state.thread_ending
            {
                return;
            }
            state.thread_ending = true;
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
                .map_or_default(Slot::release);
            // Dropping the agent waits for its process, so after the slots' lock.
            drop(released);

            // Read again under the lock, as ending a thread does.
            if let Some(stored) = unended(&self.repo, &thread.id)? {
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

    /// Cleans up a worktree and empty `postil/` branch left behind when a thread's first run is
    /// aborted on close/quit without having committed any changes past its fork (`tip == fork`
    /// and no PR). Active/`AwaitingGate` pipelines, open Ask threads with existing notes, and
    /// threads with real commits or an attached PR are left untouched so no work is ever lost.
    pub(super) fn cleanup_aborted_empty_thread(&self, thread: &Thread) {
        let Some(home) = self.home.as_deref() else {
            return;
        };

        // Any pipeline stored in `pipelines.json` (including `Stopped` ones paused by
        // `stop_all_pipelines` during close) keeps its thread so Retry works after reopen.
        if self.pipeline(&thread.id).is_some() {
            return;
        }

        if !matches!(unended(&self.repo, &thread.id), Ok(Some(_))) {
            return;
        }

        let dir = self.repo.runs_dir();
        let cleaned = (|| {
            let lock_guard = hold_thread_lock(&dir, &thread.id)?;
            let Some(stored) = unended(&self.repo, &thread.id)? else {
                return Ok::<_, Error>(false);
            };
            if stored.pull_request.is_some() || stored.tip != stored.fork {
                return Ok(false);
            }

            if stored.mode == Mode::Read
                && let Ok(header) = read_header(&log_file(&dir, &stored.id))
                && !header.notes.is_empty()
                && notes::ids(&self.repo)
                    .is_ok_and(|left| header.notes.iter().any(|n| left.contains(n)))
            {
                return Ok(false);
            }

            thread::check_place(&self.repo, home, &stored)?;

            let tip = thread::check(&self.repo, home, &stored)?;
            if tip != stored.fork {
                return Ok(false);
            }

            thread::refuse_only_here(&self.repo, home, &stored)?;
            thread::forget_checked(&self.repo, home, &stored)?;
            thread::update(&self.repo, &thread.id, |t| {
                t.state = State::Discarded;
            })?;
            remove_thread_lock(&dir, &thread.id);
            drop(lock_guard);

            Ok(true)
        })();
        if cleaned.is_ok_and(|done| done) {
            self.slots().by_thread.remove(&thread.id);
        }
    }

    /// Deletes the log of every run none of whose notes is left: a run goes with its last
    /// note (docs/design.md, "Runs"). Every run of a thread at work, here or in another window,
    /// is kept, and goes at a later delete once its work is over: the run under way may commit,
    /// and without its first log the thread would show nowhere it can be discarded.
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
    /// The runs of a thread with work nobody applied or pushed
    /// ([`Runner::has_unapplied_or_unpushed`]) stay, whatever their notes say: that no note is
    /// left may mean the review file was moved aside, or that the record that kept the run (a
    /// pipeline's) was dropped or could not be read. Only the thread the engineer deleted the
    /// last note of goes with its work: `sent_in` is the run the note just deleted was last
    /// sent in, which starts its thread ([`Runner::discard_with_its_last_note`]), and `None`
    /// when they were not told that work goes too. The id in a log's header does not say which
    /// thread is meant, as a new review file gives the ids again.
    ///
    /// Then forgets every thread whose first run's log is gone and that is not busy in this
    /// window ([`Runner::forget_threads`]): takes its lock, stops its kept agent, frees its
    /// worktree, and deletes its branch while it is at Postil's last commit.
    ///
    /// # Errors
    ///
    /// [`Error::ReadRun`] when the runs directory cannot be listed, as [`notes::ids`] for the
    /// review file, and as [`held_threads`], [`thread::all`] and [`thread::update`] for the
    /// threads: no log is deleted then, but the thread of `sent_in` may be marked discarded.
    /// [`Error::WriteRun`] when a log cannot be removed: some may be removed by then, and the
    /// rest are tried again at the next delete. Then as [`Runner::forget_threads`], once the
    /// logs are removed.
    pub(crate) fn delete_runs_without_notes(&self, sent_in: Option<&str>) -> Result<()> {
        let dir = self.repo.runs_dir();
        let numbers = run_numbers(&dir).map_err(cannot_read(&dir))?;

        let left = notes::ids(&self.repo)?;
        if let Some(run) = sent_in {
            self.discard_with_its_last_note(run, &left)?;
        }

        // The threads at work are read before what their runs leave, the threads' commits and
        // the diagrams: a run that is over by now has saved it, and the reads below see it. An
        // analysis under way in any window holds its thread's lock, whose id is the run's; no
        // diagram names it until its merge.
        let held = held_threads(&dir)?;
        let (busy, live) = self.busy_and_live_snapshot();
        // A lock let go a moment ago can read as held: asked for again, which waits for it a
        // little, one free by now is no run's.
        let running = held.into_iter().filter(|id| {
            busy.contains(id) || live.contains(id) || hold_thread_lock(&dir, id).is_err()
        });
        let mut kept_runs: HashSet<String> = running.collect();
        kept_runs.extend(busy);
        kept_runs.extend(live);
        kept_runs.extend(
            thread::all(&self.repo)?
                .into_iter()
                .filter(Self::has_unapplied_or_unpushed)
                .map(|thread| thread.id),
        );
        // And one whose worktree holds what is nowhere else, but for the one the engineer deleted
        // the last note of. Asked only of those about to go: it reads the whole worktree.
        let pipeline_ids = self.pipeline_run_ids();
        let going = |thread: &Thread| {
            thread.mode == Mode::Work
                && sent_in != Some(thread.id.as_str())
                && !kept_runs.contains(&thread.id)
                && !pipeline_ids.contains(&thread.id)
                && read_header(&log_file(&dir, &thread.id))
                    .is_ok_and(|header| !header.notes.iter().any(|note| left.contains(note)))
        };
        let alone: Vec<String> = thread::all(&self.repo)?
            .into_iter()
            .filter(|thread| going(thread) && self.refuse_only_here(thread).is_err())
            .map(|thread| thread.id)
            .collect();
        kept_runs.extend(alone);
        if !kept_runs.is_empty() {
            expand_linked_runs(&dir, &mut kept_runs);
        }

        // Diagrams that cannot be read keep every analysis log.
        let named = analysis::runs_named(&self.repo).ok();
        let mut deleted = Vec::new();
        for number in numbers {
            let id = format!("R{number}");
            if kept_runs.contains(&id) || pipeline_ids.contains(&id) {
                continue;
            }

            // A log that cannot be read names no notes this check can see: it is left alone,
            // and the panel says what is wrong with it.
            let Ok(header) = read_header(&log_file(&dir, &id)) else {
                continue;
            };
            // An analysis carries no notes: once its run is over, its log stays while a stored
            // diagram names it, as their record. A planning run's stays no longer than the run.
            let kept = if header.analysis.is_some() {
                named
                    .as_ref()
                    .is_none_or(|named| named.contains(&header.id))
            } else if header.plan.is_some() {
                false
            } else if header
                .review
                .as_ref()
                .is_some_and(|review| pipeline_ids.contains(&review.of))
            {
                true
            } else {
                header.notes.iter().any(|note| left.contains(note))
            };
            if kept {
                continue;
            }

            remove_log(&dir, &id)?;
            deleted.push(id);
        }

        self.evict_run_caches(&deleted);

        let forgotten = self.forget_threads();
        (self.notify)();

        forgotten
    }

    /// Marks the thread that run `run` starts discarded when it has work nobody applied or
    /// pushed and none of its notes is in `left`: the engineer deleted its last note, which
    /// the page says takes that work too. The thread then goes as an ended one does, now or,
    /// when it cannot yet (an uncommitted file in its worktree), at a later delete. One at
    /// work, here or in another window, is left open, and so keeps its work.
    ///
    /// # Errors
    ///
    /// As [`thread::find`], [`thread::update`] and [`hold_thread_lock`], but for
    /// [`Error::RunElsewhere`].
    fn discard_with_its_last_note(&self, run: &str, left: &[String]) -> Result<()> {
        let holds_work = || {
            thread::find(&self.repo, run)
                .map(|found| found.is_some_and(|thread| Self::has_unapplied_or_unpushed(&thread)))
        };
        if !holds_work()? {
            return Ok(());
        }

        let dir = self.repo.runs_dir();
        let has_notes = read_header(&log_file(&dir, run))
            .map_or(true, |header| header.notes.iter().any(|n| left.contains(n)));
        if has_notes || self.thread_busy(run) {
            return Ok(());
        }

        let _lock = match hold_thread_lock(&dir, run) {
            Ok(lock) => lock,
            Err(Error::RunElsewhere) => return Ok(()),
            Err(error) => return Err(error),
        };
        // Read again under the lock, as ending a thread does.
        if self.thread_busy(run) || !holds_work()? {
            return Ok(());
        }

        thread::update(&self.repo, run, |stored| stored.state = State::Discarded)
    }

    /// Forgets every thread whose first run's log is gone: frees its worktree, deletes its
    /// branch, and removes it from the record, and its lock file. Stops a kept agent that works
    /// in one. Only for a thread not busy in this window: holds its lock, then takes the slots,
    /// which is safe only while no run of this window can take that lock meanwhile. A thread
    /// whose lock another window's run holds is kept, and the next delete tries again; so is
    /// one whose follow-up still runs here when its first log went, and one with work nobody
    /// applied or pushed ([`Runner::has_unapplied_or_unpushed`]), however its log went.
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
            .filter(|thread| {
                !Self::has_unapplied_or_unpushed(thread) && !log_file(&dir, &thread.id).exists()
            })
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
                Ok(lock) => {
                    // Read again under the lock: another window's run may have committed since.
                    let stored = thread::find(&self.repo, &thread.id)?
                        .filter(|stored| !Self::has_unapplied_or_unpushed(stored));
                    if let Some(stored) = stored
                        && !self.thread_busy(&stored.id)
                    {
                        held.push((stored, lock));
                    }
                }
                // Another window's run works there; the next delete tries again.
                Err(Error::RunElsewhere) => {}
                Err(error) => return Err(error),
            }
        }

        if held.is_empty() {
            return Ok(());
        }

        let released: Vec<Released> = {
            let mut slots = self.slots();
            held.iter()
                .map(|(thread, _)| slots.remove(&thread.id))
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
                Ok(()) => {
                    self.stop_own_check(&thread.id);
                    removed.push(thread.id);
                }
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

    /// Permanently removes one finished work item (`id`, a pipeline root or standalone thread)
    /// from `pipelines.json`, `threads.json`, `.git/postil/runs/` (`.jsonl` logs and `.diff`),
    /// and its worktree / `postil/` branch (while safe under [`thread::forget`]).
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `id` is invalid, a child run id, a referenced analysis run, or
    /// does not exist; [`Error::TurnRunning`] or [`Error::PipelineConflict`] while the item is
    /// active or held by another window; [`Error::ThreadChanged`] when its worktree holds
    /// uncommitted edits; and disk errors.
    pub(crate) fn delete_work_item(&self, id: &str) -> Result<WorkCleanupReport> {
        self.remove_work_item(id, Removal::Asked)
    }

    fn remove_work_item(&self, id: &str, why: Removal) -> Result<WorkCleanupReport> {
        let id = id.trim();
        if id.is_empty() || run_number(id).is_none() {
            return Err(Error::BadRequest(format!("invalid work item id {id:?}")));
        }

        if let Some(root) = self.thread_of_pipeline_run(id)
            && root != id
        {
            return Err(Error::BadRequest(format!(
                "{id} is a stage of {root}; delete {root} instead"
            )));
        }

        let dir = self.repo.runs_dir();
        if let Ok(header) = read_header(&log_file(&dir, id)) {
            if header.follow_up.is_some() || header.review.is_some() || header.remember.is_some() {
                return Err(Error::BadRequest(format!(
                    "{id} is a child run; delete its root thread instead"
                )));
            }
            if header.analysis.is_some()
                && analysis::runs_named(&self.repo).map_or(true, |named| named.contains(&header.id))
            {
                return Err(Error::BadRequest(format!(
                    "{id} is referenced by a stored analysis diagram"
                )));
            }
        }

        if self.thread_busy(id) {
            return Err(Error::TurnRunning);
        }

        self.refuse_during_pull_work(id)?;

        let lock_guard = hold_thread_lock(&dir, id)?;

        if self.thread_busy(id) {
            return Err(Error::TurnRunning);
        }

        self.refuse_during_pull_work(id)?;

        let existing_thread = thread::find(&self.repo, id)?;
        let log_exists = log_file(&dir, id).exists();
        if self.pipeline(id).is_none() && existing_thread.is_none() && !log_exists {
            return Err(Error::BadRequest(format!("there is no work item {id}")));
        }

        // Check worktree cleanliness BEFORE mutating slots or pipelines.json so uncommitted edits
        // or active pipelines abort without evicting a kept agent session or leaving partial state.
        // Run `thread::check` before `check_no_unpushed_commits` so manual commits past
        // `stored.tip` are always detected and never silently retired.
        if let Some(stored) = &existing_thread {
            let actual_tip = if let Some(home) = self.home.as_deref() {
                thread::check_place(&self.repo, home, stored)?;
                // A merge Postil left under way is not work to keep the item for.
                self.drop_merge(stored, false);
                thread::check(&self.repo, home, stored)?
            } else {
                stored.tip.clone()
            };
            if why == Removal::Tidying {
                check_no_unpushed_commits(id, stored, &actual_tip)?;
            }
        }

        if why != Removal::Asked
            && let Some(stored) = &existing_thread
        {
            self.refuse_only_here(stored)?;
        }

        // Validate pipeline deletability and check/evict the thread slot BEFORE removing the
        // pipeline from `pipelines.json` so a racing busy slot never returns `TurnRunning` after
        // already deleting pipeline metadata.
        self.check_pipeline_deletable(id)?;

        drop(self.release_idle_slot(id)?);
        self.stop_own_check(id);

        let mut target_runs: HashSet<String> = HashSet::from([id.to_owned()]);
        let mut report = WorkCleanupReport::default();
        if let Some((pipe_runs, diff_bytes)) = self.remove_finished_pipeline(id)? {
            report.removed_pipelines = 1;
            report.freed_bytes = report.freed_bytes.saturating_add(diff_bytes);
            target_runs.extend(pipe_runs);
        }

        if let Some(stored) = existing_thread {
            if let Some(home) = self.home.as_deref() {
                thread::forget_checked(&self.repo, home, &stored)?;
            }
            thread::remove(&self.repo, std::slice::from_ref(&stored.id))?;
            report.removed_threads = 1;
        }

        expand_linked_runs(&dir, &mut target_runs);

        let live: HashSet<String> = self.live().into_iter().map(|(run, _)| run).collect();
        target_runs.retain(|run_id| !live.contains(run_id));
        let (deleted_runs, run_bytes) = remove_run_logs(&dir, &target_runs)?;
        report.count_runs(&deleted_runs, run_bytes);
        remove_thread_lock(&dir, id);
        drop(lock_guard);
        lock(&self.pull_work).remove(id);

        // Told once the rest is done.
        let forgot = self.forget_deleted_runs(&deleted_runs);

        if report.removed_pipelines > 0 {
            self.pipeline_changed();
        } else {
            (self.notify)();
        }

        forgot?;

        Ok(report)
    }

    /// Retires finished work item `id` (pipeline, thread, worktree, `postil/*` branch, and linked
    /// logs) when its lifecycle is complete (e.g. PR merged or issue closed) and it is safe to
    /// remove. Returns `true` if retired, or `false` when kept for safety (active turn, dirty
    /// worktree or one that holds what is nowhere else, unpushed local commits when
    /// `!allow_unpushed`, or already gone).
    pub(crate) fn retire_if_safe(&self, id: &str, allow_unpushed: bool) -> bool {
        let why = if allow_unpushed {
            Removal::Merged
        } else {
            Removal::Tidying
        };

        self.remove_work_item(id, why).is_ok()
    }

    /// Removes and releases thread `id`'s slot when idle, or returns [`Error::TurnRunning`].
    fn release_idle_slot(&self, id: &str) -> Result<Released> {
        let mut slots = self.slots();
        if slots.by_thread.get(id).is_some_and(Slot::busy) {
            return Err(Error::TurnRunning);
        }

        Ok(slots.remove(id))
    }

    /// After the logs of the runs `deleted` are removed: drops what is cached of them, takes
    /// their ids off the notes that name them (issue #363), and empties the trash.
    ///
    /// # Errors
    ///
    /// As [`notes::forget_runs`], once the rest is done.
    fn forget_deleted_runs(&self, deleted: &[String]) -> Result<()> {
        self.evict_run_caches(deleted);

        let forgot = notes::forget_runs(&self.repo, deleted);
        if let Some(home) = self.home.as_deref() {
            thread::empty_trash(&thread::trash_for(self.repo.root(), home));
        }

        forgot
    }

    /// Retires every idle, clean pipeline or thread in this repository associated with
    /// `pr_number` or any issue in `issue_numbers`. Never touches active runs, dirty worktrees,
    /// or branches with unpushed local commits.
    pub(crate) fn retire_for_closed_pr_or_issues(
        &self,
        pr_number: Option<u64>,
        issue_numbers: &[u64],
    ) -> usize {
        self.retire_for_closed_pr_or_issues_except(pr_number, issue_numbers, &[])
    }

    /// As [`Runner::retire_for_closed_pr_or_issues`], without the items `skip`: a merged
    /// thread that stays recorded (`cleanup: false`), or one whose pull request is read first.
    pub(crate) fn retire_for_closed_pr_or_issues_except(
        &self,
        pr_number: Option<u64>,
        issue_numbers: &[u64],
        skip: &[&str],
    ) -> usize {
        if pr_number.is_none() && issue_numbers.is_empty() {
            return 0;
        }

        self.refresh_pipelines();

        let thread_map = by_id(thread::all(&self.repo).unwrap_or_default());

        let mut ids: Vec<String> = Vec::new();
        {
            let map = lock(&self.pipelines);
            for p in map.values() {
                if p.status.is_active() || skip.contains(&p.id.as_str()) {
                    continue;
                }

                let matches_pr = pr_number
                    .is_some_and(|n| p.kind == crate::lane::WorkKind::PullRequest && p.number == n);
                let matches_issue =
                    p.kind == crate::lane::WorkKind::Issue && issue_numbers.contains(&p.number);
                if !(matches_pr || matches_issue) {
                    continue;
                }

                // Closing an issue while its PR is still open must NOT retire the open PR's
                // worktree/branch unless the PR itself is also the closed/merged target.
                if !matches_pr
                    && let Some(t) = thread_map.get(&p.id)
                    && let Some(pr) = &t.pull_request
                    && pr.state == crate::thread::PullState::Open
                    && pr_number != crate::github::pr_number_from_url(&pr.url)
                {
                    continue;
                }

                if !ids.contains(&p.id) {
                    ids.push(p.id.clone());
                }
            }
        }

        if pr_number.is_some() {
            for t in thread_map.values() {
                let number = t
                    .pull_request
                    .as_ref()
                    .and_then(|pr| crate::github::pr_number_from_url(&pr.url));
                if number == pr_number && !skip.contains(&t.id.as_str()) && !ids.contains(&t.id) {
                    ids.push(t.id.clone());
                }
            }
        }

        ids.iter()
            .filter(|id| self.retire_if_safe(id, false))
            .count()
    }

    /// Sweeps all safe Done work items (finished pipelines, ended standalone threads, and
    /// orphaned finished run logs including completed Plan logs) from state and disk.
    ///
    /// Never removes active runs/pipelines, unsubmitted completed PR reviews, threads busy in
    /// any window, open worktrees with unapplied or unpushed commits, unreadable logs, or
    /// analysis logs referenced by stored diagrams.
    ///
    /// # Errors
    ///
    /// As [`held_threads`], [`thread::all`], [`thread::remove`], or log removal errors.
    pub(crate) fn clear_done_work(&self) -> Result<WorkCleanupReport> {
        // Refresh pipelines from disk before snapshotting threads so a pipeline finished in
        // another window is always paired with its thread record for unapplied/unpushed checks.
        self.refresh_pipelines();

        let dir = self.repo.runs_dir();
        let (busy_threads, live_runs) = self.busy_and_live_snapshot();
        let held_elsewhere: HashSet<String> = held_threads(&dir)?.into_iter().collect();
        let thread_map = by_id(thread::all(&self.repo)?);

        let (candidates, kept_unapplied_pipelines) =
            self.done_pipeline_candidates(&thread_map, &busy_threads, &held_elsewhere);
        let mut report = WorkCleanupReport {
            kept_unapplied: kept_unapplied_pipelines,
            ..WorkCleanupReport::default()
        };

        // Hold every acquired thread lock until AFTER drop_pipelines, thread::remove, and
        // remove_thread_lock finish so no other window can race into a thread being cleaned.
        let mut held_locks: HashMap<String, File> = HashMap::new();
        let mut ready_pipelines = Vec::new();
        let mut pipeline_threads: HashMap<String, Thread> = HashMap::new();
        for (pid, run_ids) in candidates {
            if run_ids.iter().any(|r| live_runs.contains(r)) {
                continue;
            }

            let has_thread =
                thread_map.contains_key(&pid) || thread::find(&self.repo, &pid)?.is_some();
            if has_thread {
                let kept = &mut report.kept_only_here;
                let Some((lock_guard, fresh)) = self.lock_and_check_thread(&dir, &pid, false, kept)
                else {
                    continue;
                };
                if let Some(stored) = fresh {
                    pipeline_threads.insert(pid.clone(), stored);
                }
                held_locks.insert(pid.clone(), lock_guard);
            }

            ready_pipelines.push(pid);
        }

        let (dropped_pipes, diff_bytes) = self.drop_pipelines(&ready_pipelines);
        report.removed_pipelines = dropped_pipes.len();
        report.freed_bytes = report.freed_bytes.saturating_add(diff_bytes);

        let mut threads_to_forget: Vec<Thread> = dropped_pipes
            .iter()
            .filter_map(|pid| pipeline_threads.remove(pid))
            .collect();

        let dropped_set: HashSet<&str> = dropped_pipes.iter().map(String::as_str).collect();
        held_locks.retain(|id, _| dropped_set.contains(id.as_str()));

        let kept_pipeline_runs = self.pipeline_run_ids();
        for thread in thread_map.values() {
            if dropped_set.contains(thread.id.as_str())
                || kept_pipeline_runs.contains(&thread.id)
                || busy_threads.contains(&thread.id)
                || held_elsewhere.contains(&thread.id)
                || live_runs.contains(&thread.id)
            {
                continue;
            }
            if thread.state.ended() {
                if let Some((lock_guard, Some(fresh))) =
                    self.lock_and_check_thread(&dir, &thread.id, true, &mut report.kept_only_here)
                {
                    held_locks.insert(fresh.id.clone(), lock_guard);
                    threads_to_forget.push(fresh);
                }
            } else if thread.mode == Mode::Work && Self::has_unapplied_or_unpushed(thread) {
                report.kept_unapplied += 1;
            } else if thread.mode == Mode::Read {
                report.kept_asks += 1;
            }
        }

        let removed_thread_ids = self.forget_checked_threads(&threads_to_forget);
        thread::remove(&self.repo, &removed_thread_ids)?;
        for id in &removed_thread_ids {
            remove_thread_lock(&dir, id);
        }

        drop(held_locks);
        report.removed_threads = removed_thread_ids.len();

        let orphan_targets = self.collect_sweepable_logs(&dir)?;
        let (deleted_runs, run_bytes) = remove_run_logs(&dir, &orphan_targets)?;
        report.count_runs(&deleted_runs, run_bytes);

        // Told once the rest is done.
        let forgot = self.forget_deleted_runs(&deleted_runs);

        if report.removed_pipelines > 0 {
            self.pipeline_changed();
        } else if report.removed_threads > 0 || report.removed_runs > 0 {
            (self.notify)();
        }

        forgot?;

        Ok(report)
    }

    /// Snapshots busy thread ids and live run ids under `self.slots()` before taking any
    /// pipeline locks (preserving the slots-before-pipelines lock order).
    fn busy_and_live_snapshot(&self) -> (HashSet<String>, HashSet<String>) {
        let slots = self.slots();
        let mut busy_threads = HashSet::new();
        let mut live_runs = HashSet::new();
        for (tid, slot) in &slots.by_thread {
            if slot.busy() {
                busy_threads.insert(tid.clone());
            }
            if let Some(run) = &slot.run {
                let state = run.state();
                if state.live() {
                    live_runs.insert(state.header.id.clone());
                }
            }
        }

        (busy_threads, live_runs)
    }

    /// Acquires `id`'s thread lock, verifies the thread is not busy in this window, re-reads its
    /// fresh record, verifies eligibility and worktree cleanliness, and releases any kept slot.
    /// Counts in `kept_only_here` a thread kept for what its worktree alone holds.
    fn lock_and_check_thread(
        &self,
        dir: &Path,
        id: &str,
        standalone_only: bool,
        kept_only_here: &mut usize,
    ) -> Option<(File, Option<Thread>)> {
        let lock_guard = hold_thread_lock(dir, id).ok()?;

        if self.thread_busy(id) {
            return None;
        }

        let fresh = thread::find(&self.repo, id).ok()?;
        if let Some(stored) = &fresh {
            let eligible = if standalone_only {
                stored.state.ended()
            } else {
                !Self::has_unapplied_or_unpushed(stored)
            };
            if !eligible {
                return None;
            }

            if let Some(home) = self.home.as_deref()
                && (thread::check_place(&self.repo, home, stored).is_err()
                    || thread::check(&self.repo, home, stored).is_err())
            {
                return None;
            }

            if let Err(error) = self.refuse_only_here(stored) {
                // One that could not be read is kept too, and is not known to hold anything.
                *kept_only_here += usize::from(matches!(error, Error::ThreadChanged { .. }));

                return None;
            }
        }

        // Release the kept agent/slot only once all eligibility and cleanliness checks pass so a
        // skipped thread keeps its warm agent session intact.
        drop(self.release_idle_slot(id).ok()?);

        Some((lock_guard, fresh))
    }

    /// Frees worktrees and deletes `postil/` branches for threads already checked under their
    /// locks, returning the IDs that succeeded.
    fn forget_checked_threads(&self, threads: &[Thread]) -> Vec<String> {
        threads
            .iter()
            .filter(|stored| {
                self.home
                    .as_deref()
                    .is_none_or(|home| thread::forget_checked(&self.repo, home, stored).is_ok())
            })
            .map(|stored| {
                self.stop_own_check(&stored.id);
                stored.id.clone()
            })
            .collect()
    }

    /// Identifies finished run logs on disk that belong to no live run, no remaining pipeline,
    /// no remaining thread (including follow-ups/reviews), and no stored analysis diagram.
    ///
    /// Lists `run_numbers` *before* reading fresh live/held/thread/pipeline sets so a run started
    /// concurrently after listing is never swept, and skips unreadable headers so corrupt or
    /// half-written logs are preserved.
    fn collect_sweepable_logs(&self, dir: &Path) -> Result<HashSet<String>> {
        let numbers = run_numbers(dir).map_err(cannot_read(dir))?;

        let (_, live_runs) = self.busy_and_live_snapshot();
        let held_elsewhere = held_threads(dir)?;
        let remaining_threads = thread::all(&self.repo)?;
        let analysis_named = analysis::runs_named(&self.repo);
        let keep_all_analysis = analysis_named.is_err();

        let mut keep = live_runs;
        keep.extend(held_elsewhere);
        keep.extend(self.pipeline_run_ids());
        keep.extend(remaining_threads.into_iter().map(|thread| thread.id));
        keep.extend(analysis_named.into_iter().flatten());

        // Single pass over headers: build parent -> children adjacency and record candidates.
        let mut children_by_parent: HashMap<String, Vec<String>> = HashMap::new();
        let mut readable_ids: Vec<String> = Vec::new();
        for number in numbers {
            let id = format!("R{number}");
            let Ok(header) = read_header(&log_file(dir, &id)) else {
                // Preserve unreadable or half-written logs (matching `delete_runs_without_notes`).
                keep.insert(id);
                continue;
            };
            if header.analysis.is_some() && keep_all_analysis {
                keep.insert(id.clone());
            }

            if let Some(parent) = parent_run_of(&header) {
                children_by_parent
                    .entry(parent)
                    .or_default()
                    .push(id.clone());
            }

            readable_ids.push(id);
        }

        expand_with_adjacency(&children_by_parent, &mut keep);

        let sweep = readable_ids
            .into_iter()
            .filter(|id| !keep.contains(id))
            .collect();

        Ok(sweep)
    }

    /// Evicts deleted run ids from slots, LRU disk cache, summary index cache, and latest cache.
    fn evict_run_caches(&self, deleted: &[String]) {
        if deleted.is_empty() {
            return;
        }

        let deleted_set: HashSet<&str> = deleted.iter().map(String::as_str).collect();
        {
            let mut slots = self.slots();
            let gone = |run: &Option<Arc<Run>>| {
                run.as_ref()
                    .is_some_and(|r| deleted_set.contains(r.state().header.id.as_str()))
            };
            if gone(&slots.latest) {
                slots.latest = slots.newest_live();
            }

            for slot in slots.by_thread.values_mut() {
                if gone(&slot.run) {
                    slot.run = None;
                }
            }
        }

        lock(&self.disk_runs).retain(|entry| !deleted_set.contains(entry.id.as_str()));
        lock(&self.index_cache).retain(|id, _| !deleted_set.contains(id.as_str()));
        *lock(&self.latest_on_disk) = None;
        *lock(&self.pipeline_runs_on_disk) = None;
    }
}

/// The thread `id`, as recorded, while it has not ended ([`State::ended`]).
fn unended(repo: &Repo, id: &str) -> Result<Option<Thread>> {
    Ok(thread::find(repo, id)?.filter(|thread| !thread.state.ended()))
}

/// `threads` by id.
fn by_id(threads: Vec<Thread>) -> HashMap<String, Thread> {
    threads
        .into_iter()
        .map(|thread| (thread.id.clone(), thread))
        .collect()
}

/// Refuses automatic retirement when `stored` is an open/evicted writable thread with commits
/// (`actual_tip`) that have not been pushed to its pull request (or no pull request opened at
/// all).
fn check_no_unpushed_commits(id: &str, stored: &Thread, actual_tip: &str) -> Result<()> {
    if stored.state.ended() || stored.mode == Mode::Read {
        return Ok(());
    }

    let has_unpushed = match &stored.pull_request {
        Some(pr) => pr.last_pushed.as_deref() != Some(actual_tip),
        // No PR ever opened on a writable branch with commits: never discard silently.
        None => actual_tip != stored.fork,
    };
    if has_unpushed {
        return Err(Error::BadRequest(format!(
            "{id} has unpushed local commits"
        )));
    }

    Ok(())
}

/// The direct parent run id of `header` (`follow_up`, `review`, or `remember`), if any.
fn parent_run_of(header: &Header) -> Option<String> {
    header
        .follow_up
        .as_ref()
        .map(|f| f.of.clone())
        .or_else(|| header.review.as_ref().map(|r| r.of.clone()))
        .or_else(|| header.remember.as_ref().map(|r| r.of.clone()))
}

/// Expands `ids` in O(N) by walking `children_by_parent`.
fn expand_with_adjacency(
    children_by_parent: &HashMap<String, Vec<String>>,
    ids: &mut HashSet<String>,
) {
    let mut left: Vec<String> = ids.iter().cloned().collect();
    while let Some(id) = left.pop() {
        for child in children_by_parent.get(&id).into_iter().flatten() {
            if ids.insert(child.clone()) {
                left.push(child.clone());
            }
        }
    }
}

/// Expands `ids` to include every follow-up, review stage, or memory-draft descendant in `dir`.
fn expand_linked_runs(dir: &Path, ids: &mut HashSet<String>) {
    let Ok(numbers) = run_numbers(dir) else {
        return;
    };

    let mut children_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    for number in numbers {
        let id = format!("R{number}");
        let Ok(header) = read_header(&log_file(dir, &id)) else {
            continue;
        };
        if let Some(parent) = parent_run_of(&header) {
            children_by_parent.entry(parent).or_default().push(id);
        }
    }

    expand_with_adjacency(&children_by_parent, ids);
}

/// Removes every `R*.jsonl` file in `dir` whose id is in `targets`, returning deleted ids and
/// total bytes freed. Missing files are skipped cleanly.
fn remove_run_logs(dir: &Path, targets: &HashSet<String>) -> Result<(Vec<String>, u64)> {
    let mut deleted = Vec::new();
    let mut freed_bytes = 0u64;
    for id in targets {
        let bytes = fs::metadata(log_file(dir, id)).map_or(0, |m| m.len());
        if remove_log(dir, id)? {
            deleted.push(id.clone());
            freed_bytes = freed_bytes.saturating_add(bytes);
        }
    }

    Ok((deleted, freed_bytes))
}
