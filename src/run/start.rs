//! Background start thread for a run: worktree setup, agent spawn, memory recall, and commits.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::sync::{Arc, Mutex, MutexGuard};

use super::events::{
    Readiness, begin, commit_message, first_memory_notice, mcp_servers, no_snapshot, on_event,
};
use super::resume::{self, OpenedUnder};
use super::{
    AVAILABLE_COMMANDS_GRACE, Held, MAX_REVIEW_QUERY_PATHS, Pending, ReviewSnapshots, Runner,
    START_TIMEOUT, Slot, Slots, Worktree,
};
use crate::acp::{
    Agent, AvailableCommand, Event, Launch, McpServer, Opened, SessionAsk, StopReason,
};
use crate::effort::EffortChoice;
use crate::error::{Error, Result, error_chain};
use crate::memory::RunMemory;
use crate::notes;
use crate::panics;
use crate::profile::PromptProfile;
use crate::repo::Repo;
use crate::review;
use crate::run::log::{Entry, Point, Run, remove_thread_lock};
use crate::run::prompts::notes_asked;
use crate::sandbox::SandboxMode;
use crate::settings::TeamMemory;
use crate::skills::{self, SkillAccess, SkillTask};
use crate::standards;
use crate::sync::lock;
use crate::thread::{self, Mode, State, Thread};

/// Holds back an agent's exit while it reopens a session ([`Runner::open_agent`]): one that
/// exits as it reopens is replaced by a new process, and its exit, delivered on its reader
/// thread before or after the reopen fails, would end the run the new one goes on with. Only
/// a reopen that succeeded opens the gate.
struct ExitGate(Mutex<ExitHeld>);

enum ExitHeld {
    /// The exit, if one came, held back until the reopen succeeds, and for good when it fails.
    Holding(Option<Event>),
    /// Every event is passed on.
    Passing,
}

impl ExitGate {
    fn new() -> Self {
        Self(Mutex::new(ExitHeld::Holding(None)))
    }

    /// `event`, unless it is an exit the gate holds back.
    fn pass(&self, event: Event) -> Option<Event> {
        match &mut *lock(&self.0) {
            ExitHeld::Holding(exit) if matches!(event, Event::Exited { .. }) => {
                *exit = Some(event);
                None
            }
            _ => Some(event),
        }
    }

    /// Lets every event pass from now on, and returns the exit held back, if one came.
    fn open(&self) -> Option<Event> {
        match std::mem::replace(&mut *lock(&self.0), ExitHeld::Passing) {
            ExitHeld::Holding(exit) => exit,
            ExitHeld::Passing => None,
        }
    }
}

/// The snapshot after a run being taken ([`Runner::record_end_snapshot`]), over when dropped.
struct TakingSnapshot<'a>(&'a Run);

impl Drop for TakingSnapshot<'_> {
    fn drop(&mut self) {
        self.0.git_ended(|state| state.after_busy = false);
    }
}

impl Runner {
    /// Starts the agent on its own thread, then sends the prompt, unless the agent was let go
    /// meanwhile (the run cancelled, the project closed). A new thread's worktree is made
    /// there first ([`thread::make`]), which takes as long as a checkout.
    ///
    /// The agent's session gets team memory when the run asks for it and hippius-mem is Ready
    /// ([`Memory::for_run`], which may wait for a check). Its prompt of notes has the line about
    /// team memory exactly when the session got the server, whether or not it was built with
    /// it ([`Prompt::for_memory`]); when it got none, the run's dialog says why, once. A review's
    /// first stage with team memory on recalls the review's memories first
    /// ([`Runner::recall_for_review`]).
    ///
    /// # Errors
    ///
    /// The system's error when that thread cannot be spawned; the caller records it in the
    /// run.
    pub(super) fn start(self: &Arc<Self>, pending: Pending) -> std::io::Result<()> {
        let runner = Arc::clone(self);
        let (cleaner, run, thread) = (
            Arc::clone(self),
            Arc::clone(&pending.run),
            pending.thread.clone(),
        );
        let start_agent = move || {
            #[cfg(test)]
            runner.panic_if("start");

            let mut pending = pending;
            let id = pending.thread.id.clone();
            let run_id = pending.run.state().header.id.clone();
            if !runner.readied(&mut pending, &run_id) {
                return (runner.notify)();
            }

            let failed = {
                let (run, id, run_id) = (Arc::clone(&pending.run), id.clone(), run_id.clone());
                let runner = Arc::clone(&runner);
                move |error: &Error| {
                    let msg = error_chain(error);

                    // Before the failure, which ends the log: the page then warns that a
                    // follow-up is refused too until the engineer fixes why.
                    if matches!(error, Error::AgentNotStarted { .. }) {
                        run.record(Entry::AgentNotStarted);
                    }

                    run.record(Entry::Failed { error: msg.clone() });
                    runner.fail_pipeline_run(&id, &run_id, msg);
                }
            };

            // Blocks until the login shell has said where programs are, a few seconds at most
            // and only once per app.
            let search_path = runner.agents.wait();
            let servers = mcp_servers(&pending.run, runner.memory_for(&pending));
            pending.check_reopen(!servers.is_empty());
            let Some(opened) = runner.open_agent(&mut pending, &search_path, &servers) else {
                return;
            };

            let generation = pending.generation;

            pending.settle_reopen(&opened);

            // Never reconcile live workspace ACP commands into `Agent skills:` directives for an
            // untrusted PR checkout: a fork PR could define a workspace `/pr-review` skill.
            let available_commands = match (&opened, pending.skill_task) {
                (Ok(opened), Some(_)) if !pending.untrusted_checkout => opened
                    .agent
                    .wait_available_commands(AVAILABLE_COMMANDS_GRACE),
                _ => None,
            };

            // Kept before the prompt goes, so the session is on record when the turn ends: a
            // follow-up sent the moment it ends reopens it. Written before the slots lock is
            // taken, as `keep_session` must be.
            if let Ok(opened) = &opened {
                let under = OpenedUnder {
                    choice: &pending.agent,
                    cwd: &pending.thread.path,
                    // Whether the agent was asked with team memory, which a follow-up asks
                    // the same way: one that refused it is reopened with it asked again, and
                    // refuses it as it did, saying so.
                    mcp: !servers.is_empty(),
                    sandboxed: pending.sandbox != SandboxMode::None,
                };
                let session = resume::reopenable(&opened.agent);
                runner.keep_session(&pending.thread, &pending.run, session, &under);
            }

            let mut slots = runner.slots();
            let Some(slot) = slots.held_by(&id, generation) else {
                // The run already says why. An agent that started after all is stopped by
                // dropping it, after the lock: dropping it waits for its process.
                drop(slots);
                drop(opened);

                return;
            };

            match opened {
                Err(error) => {
                    slot.agent = Held::None;
                    drop(slots);
                    failed(&error);
                }
                Ok(opened) => {
                    let effort = opened.agent.effort().clone();
                    let started = Arc::clone(&pending.run);
                    Self::finish_opened_session(
                        slot,
                        pending,
                        opened,
                        !servers.is_empty(),
                        available_commands.as_deref(),
                    );
                    drop(slots);
                    runner.stage_effort(&id, &run_id, effort);
                    runner.watch_stage(&id, &started);
                }
            }

            (runner.notify)();
        };
        let start = move || {
            if let Err(problem) = panics::catch(start_agent) {
                return cleaner.end_after_panic(&run, &thread, &problem);
            }

            // Every slots guard is dropped by now. A run that ended here (its worktree could not
            // be made, a Stop came while it was, its agent did not start) ends a deleted ask's
            // thread as an agent's last event does; one that goes on returns at once.
            cleaner.forget_deleted_ask(&run, &thread);
            let closed = cleaner.slots().closed;
            cleaner.finish_aborted_run(&run, &thread, closed);
        };

        std::thread::Builder::new()
            .name("agent-start".to_owned())
            .spawn(start)
            .map(drop)
    }

    /// What `pending`'s agent gets of team memory ([`Memory::for_run`]): nothing in a sandbox,
    /// which keeps the server from its configuration.
    fn memory_for(&self, pending: &Pending) -> RunMemory {
        if pending.sandbox == SandboxMode::None {
            return self.memory.for_run(pending.memory);
        }

        RunMemory::None {
            notice: (pending.memory == TeamMemory::On).then(|| {
                "team memory was not given: this run is in a sandbox that keeps the server out. \
                 The memories Postil recalled for it are in its prompt."
                    .to_owned()
            }),
        }
    }

    /// Starts `pending`'s agent, with `servers`, looked for on `search_path`, and opens its
    /// session: the thread's session to reopen when `pending` names one, else a new one. An
    /// agent that exits or falls silent as it reopens the session is let go, and a new process
    /// opens a new session ([`Pending::fall_back`]), which the thread keeps in its place; the
    /// one let go has a generation of its own, so what it still reports is dropped. `None`
    /// when the agent was let go meanwhile (the run stopped, the project closed).
    fn open_agent(
        self: &Arc<Self>,
        pending: &mut Pending,
        search_path: &OsStr,
        servers: &[McpServer],
    ) -> Option<Result<Opened>> {
        let id = pending.thread.id.clone();
        // Why the effort asked for is not set, once a process was lost setting it.
        let mut not_set: Option<String> = None;
        loop {
            let generation = pending.generation;
            if self.slots().let_go(&id, generation) {
                return None;
            }

            let launch = Launch {
                command: &pending.agent.command,
                cwd: &pending.thread.path,
                search_path,
                mcp_servers: servers,
                timeout: START_TIMEOUT,
                sandbox: pending.sandbox,
                branch: Some(&pending.thread.branch),
                read_only: pending.run.state().header.only_reads(),
            };

            // Weak: the runner owns the agent, whose reader thread owns this callback.
            let events = Arc::downgrade(self);
            let thread = id.clone();

            let ask = SessionAsk::of(&pending.agent);
            let ask = SessionAsk {
                effort: match not_set {
                    None => ask.effort,
                    Some(_) => EffortChoice::default(),
                },
                ..ask
            };

            // While a session is reopened, or its effort set, the agent's exit is held back:
            // one that exits then is replaced, and its exit must not end the run ([`ExitHeld`]).
            let gate = Arc::new(ExitGate::new());
            let holds =
                (pending.reopen.is_some() || !ask.effort.asks_nothing()).then(|| Arc::clone(&gate));
            let starting = match Agent::spawn(&launch, move |event| {
                let event = match &holds {
                    Some(gate) => gate.pass(event),
                    None => Some(event),
                };
                if let Some(event) = event {
                    on_event(&events, &thread, generation, event);
                }
            }) {
                Ok(starting) => starting,
                Err(error) => return Some(Err(error)),
            };
            // Stoppable from here on; a cancel or close that came first wins, and dropping
            // `starting` stops it.
            {
                let mut slots = self.slots();
                let slot = slots.held_by(&id, generation)?;
                slot.agent = Held::Starting(starting.stopper());
            }

            let mut opened = match &pending.reopen {
                Some(from) => {
                    let ask = SessionAsk {
                        ran_at: from.session.effort.as_deref(),
                        ..ask
                    };
                    starting.reopen_session(&from.session.id, &ask)
                }
                None => starting.open_session(&ask),
            };
            if let (Ok(opened), Some(why)) = (&mut opened, &not_set) {
                opened.agent.effort_not_set(why);
            }

            let Err(error) = &opened else {
                // An exit held back while the session was reopened ends the run as any does, and
                // one from now on passes.
                if let Some(exit) = gate.open() {
                    on_event(&Arc::downgrade(self), &id, generation, exit);
                }
                return Some(opened);
            };
            // A process that failed to reopen the session goes on holding its exit, which the
            // reader may report only after the error came back here: it is never let through.
            // Only one that exited or fell silent as it tried is replaced: an agent that refused
            // the session opened a new one itself (`Starting::reopen_session`), and any other
            // error would come from a new process too, so the run fails as a start does.
            let exited = matches!(error, Error::AgentExited { .. } | Error::AgentSilent { .. });
            // One lost as its effort was set is replaced by one asked for none, which reopens
            // the same session.
            let lost_to_effort = matches!(error, Error::EffortNotSet { .. });
            let from = pending.reopen.take_if(|_| exited);
            if from.is_none() && !lost_to_effort {
                return Some(opened);
            }

            // The process that failed goes, under a generation of its own, so nothing it still
            // reports reaches the run; dropped after the lock, as dropping waits for it.
            let released = {
                let mut slots = self.slots();
                let slot = slots.held_by(&id, generation)?;
                let released = slot.release_agent();
                pending.generation = slot.generation;
                released
            };
            drop(released);
            match from {
                Some(from) => pending.fall_back(*from, &error_chain(error)),
                None => not_set = Some(error_chain(error)),
            }
        }
    }

    /// Starts a newly opened ACP session on `slot`, recording any team-memory refusal notice.
    fn finish_opened_session(
        slot: &mut Slot,
        pending: Pending,
        opened: Opened,
        had_servers: bool,
        available_commands: Option<&[AvailableCommand]>,
    ) {
        let Opened {
            agent,
            servers_refused,
            reopened: _,
        } = opened;
        let given = if had_servers && servers_refused.is_none() {
            TeamMemory::On
        } else {
            TeamMemory::Off
        };

        if let Some(refused) = servers_refused {
            first_memory_notice(
                &pending.run,
                format!("team memory was not given: {refused}"),
            );
        }

        let mut prompt = pending.prompt.for_memory(given);
        if !pending.untrusted_checkout
            && let (Some((task, access)), Some(available)) =
                (pending.skill_task, available_commands)
        {
            let updated = skills::directive(&pending.agent.name, task, access, Some(available));
            prompt.text = skills::replace_directive(&prompt.text, updated.as_deref());
        }

        begin(
            &agent,
            &pending.run,
            &pending.ids,
            &prompt,
            &pending.thread.path,
        );
        slot.agent = Held::Ready {
            choice: pending.agent,
            agent,
        };
    }

    /// Makes the worktree of `pending`'s new or evicted thread on its start thread, once the
    /// disk has room for it ([`Runner::free_disk`]), then marks the slot done making. Returns
    /// whether the agent is to start: not when the worktree could not be made, nor when the run
    /// was stopped or the project closed meanwhile; the run then ends here, saying why, and
    /// with it the thread's lock.
    fn make_for(&self, pending: &Pending) -> Readiness {
        let id = &pending.thread.id;
        let made = self.make_worktree(pending);
        let (gone, closed) = {
            let mut slots = self.slots();
            if let Some(slot) = slots.by_thread.get_mut(id) {
                slot.making = false;
                // A remade worktree is on its branch's commit, which a commit the engineer
                // made there before the eviction moved past the recorded tip: a proposer's
                // undo goes back to it.
                if let Ok(Some(tip)) = &made {
                    slot.thread.tip.clone_from(tip);
                    slot.thread.state = State::Open;
                }
            }
            (slots.let_go(id, pending.generation), slots.closed)
        };
        if gone {
            pending.run.record(if closed {
                Entry::Failed {
                    error: "stopped: Postil closed the project while it ran".to_owned(),
                }
            } else {
                Entry::Ended {
                    reason: StopReason::Cancelled,
                }
            });

            return Readiness::Stopped;
        }

        let tip = match made {
            Ok(tip) => tip,
            Err(error) => {
                let error = error_chain(&error);
                pending.run.record(Entry::Failed {
                    error: error.clone(),
                });

                return Readiness::Failed(format!("its worktree could not be made: {error}"));
            }
        };
        let before = match (&pending.worktree, tip) {
            // A new thread's run is a run of notes, which takes snapshots unless its thread
            // only reads: the one before is the commit the worktree was made at.
            (Worktree::Make { snapshot }, _) => snapshot.then(|| pending.thread.fork.clone()),
            (Worktree::Remake { snapshot }, tip) => tip.filter(|_| *snapshot),
            (Worktree::Made, _) => None,
        };
        if let Some(before) = before {
            pending.run.record_snapshot(Point::Before, before);
        }

        Readiness::Ready
    }

    /// Ends `run`, a follow-up or a memory draft for the thread's kept agent, which ended, or
    /// whose thread another window evicted, after it was chosen, lets go of `slots`, and
    /// returns the error to answer with. Its prompt was written for that agent, which knows
    /// the thread so far: a fresh one given it would start from a bare line. Sent again, it
    /// goes to a fresh agent, told the thread.
    pub(super) fn kept_agent_lost(&self, run: &Run, slots: MutexGuard<'_, Slots>) -> Error {
        let error = Error::BadRequest(
            "the thread's agent ended, or another window made room in its place, before this \
             reached it: send it again, to a new agent told the thread so far"
                .to_owned(),
        );
        run.record(Entry::Failed {
            error: error.to_string(),
        });
        drop(slots);
        (self.notify)();

        error
    }

    /// [`Runner::ready_for_agent`], and whether the agent is to start. When it is not, the
    /// pipeline whose stage run `run_id` is stops, when the run was stopped or the project
    /// closed meanwhile, as the Stop or the close would have it, or fails, saying why.
    fn readied(&self, pending: &mut Pending, run_id: &str) -> bool {
        match self.ready_for_agent(pending) {
            Readiness::Ready => true,
            Readiness::Stopped => {
                self.stop_running_pipeline(&pending.thread.id);
                false
            }
            Readiness::Failed(error) => {
                self.fail_pipeline_run(&pending.thread.id, run_id, error);
                false
            }
        }
    }

    /// Readies `pending` on its start thread, before its agent starts: makes its worktree when
    /// it is still to be made ([`Runner::make_for`]), then, for a review's first stage with
    /// team memory on, recalls the review's memories ([`Runner::recall_for_review`]). Returns
    /// whether the agent is to start, as `make_for` does.
    fn ready_for_agent(&self, pending: &mut Pending) -> Readiness {
        if !matches!(pending.worktree, Worktree::Made) {
            let ready = self.make_for(pending);
            if ready != Readiness::Ready {
                return ready;
            }
        }

        // After the worktree is there and the snapshot before the run is taken, so the run's
        // changes are the merge's, and before the agent starts, which never merges itself.
        if let Err(error) = self.merge_for_stage(pending) {
            let error = error_chain(&error);
            pending.run.record(Entry::Failed {
                error: error.clone(),
            });

            return Readiness::Failed(error);
        }

        if let Some(snapshots) = pending.review_recall.take()
            && (pending.memory == TeamMemory::On
                || (pending.memory == TeamMemory::Auto && self.memory.is_ready()))
        {
            self.recall_for_review(pending, &snapshots);
        }

        Readiness::Ready
    }

    /// Recalls the team memories the review whose first stage is `pending` checks the work
    /// against (docs/review-assist.md, "Review checks against memory"), for the reviewed run's
    /// prompt and each path it changed: its edits' diffs, then the paths that differ between its
    /// `snapshots`, which a command's edits are among. The chain keeps them for every stage, and
    /// the stage's prompt is built again with them. When none can be read, the stage runs as it
    /// was, and says why as its run's memory notice, never as its problem: the run did not fail.
    ///
    /// Runs on the stage's start thread, with no lock held while git runs and while it waits
    /// for hippius-mem ([`Memory::recall_review`], up to 30 s). A Stop meanwhile lets the stage
    /// go, and the memories are dropped.
    fn recall_for_review(&self, pending: &mut Pending, snapshots: &ReviewSnapshots) {
        let id = &pending.thread.id;
        let (asked, files) = {
            let mut slots = self.slots();
            let Some(chain) = slots
                .held_by(id, pending.generation)
                .and_then(|slot| slot.chain.as_ref())
            else {
                return;
            };
            (
                notes_asked(&chain.work.prompt).trim().to_owned(),
                chain.files.clone(),
            )
        };
        let found = self
            .review_queries(asked, files, snapshots)
            .and_then(|queries| self.memory.recall_review(self.repo.root(), queries));
        let block = match found {
            Ok(found) => review::MemoryBlock::new(found),
            Err(why) => {
                pending.run.state().memory_notice =
                    Some(format!("team memory could not be checked: {why}"));

                return;
            }
        };
        if block.is_empty() {
            return;
        }

        let work = {
            let mut slots = self.slots();
            let Some(chain) = slots
                .held_by(id, pending.generation)
                .and_then(|slot| slot.chain.as_mut())
            else {
                return;
            };
            // Only the first stage recalls (`Runner::review`), and the first of a chain proposes.
            debug_assert!(
                !chain.stage.judges(),
                "a review's memories are recalled for its first stage, which proposes"
            );
            chain.work.memories = block;
            chain.work.clone()
        };
        let base = review::propose_prompt(&work, PromptProfile::of(&pending.agent.name));
        let guidance = self.guidance(
            standards::Role::ReviewPropose,
            self.holds_others_code(&pending.thread),
            pending.memory,
        );
        let with_standards =
            standards::attach_to_prompt(&base, standards::Role::ReviewPropose, &guidance);
        pending.prompt.text = skills::apply_to_prompt(
            &with_standards,
            &pending.agent.name,
            SkillTask::Review,
            SkillAccess::ReadOnly,
            None,
        );
    }

    /// What a review recalls for: the reviewed run's notes as asked (`asked`, left out when
    /// empty), then each path it changed once, `files` (its edits' diffs) first, then the
    /// paths that differ between its snapshots: a command's edits, which report no diff to
    /// Postil, are among them. A renamed file is its old path and its new one.
    ///
    /// # Errors
    ///
    /// Why the paths that differ between `snapshots` could not be read ([`Repo::changed_paths`]).
    fn review_queries(
        &self,
        asked: String,
        files: Vec<String>,
        snapshots: &ReviewSnapshots,
    ) -> std::result::Result<Vec<String>, String> {
        let mut seen: HashSet<String> = files.iter().cloned().collect();
        let mut paths = files;
        paths.truncate(MAX_REVIEW_QUERY_PATHS);
        if paths.len() < MAX_REVIEW_QUERY_PATHS
            && let (Some(before), Some(after)) = (&snapshots.before, &snapshots.after)
            && before != after
        {
            let changed = self.repo.changed_paths(before, after).map_err(|error| {
                format!(
                    "the reviewed run's changed paths could not be read: {}",
                    error_chain(&error)
                )
            })?;
            for changed in changed {
                if paths.len() >= MAX_REVIEW_QUERY_PATHS {
                    break;
                }
                if seen.insert(changed.path.clone()) {
                    paths.push(changed.path);
                }
            }
        }

        let asked = Some(asked).filter(|asked| !asked.is_empty());

        Ok(asked.into_iter().chain(paths).collect())
    }

    /// Takes new thread `id`, whose worktree will not be made, out of the record, and removes
    /// its lock file, which no record then names: nothing would ever forget it. A record that
    /// cannot be changed stays as it was; the run says why the thread failed. The caller's run
    /// still holds the thread's lock: a window that took it meanwhile would lock the file
    /// being removed, and a third one a new file, both working in the thread.
    pub(super) fn drop_new_thread(&self, id: &str) {
        drop(thread::remove(&self.repo, &[id.to_owned()]));
        remove_thread_lock(&self.repo.runs_dir(), id);
    }

    /// Makes the worktree of `pending`'s new or evicted thread ([`thread::make`]) once the disk
    /// has room for it ([`Runner::free_disk`]), and records in the thread what it was not
    /// given; a record that cannot be written loses that list only. Returns, for an evicted
    /// thread, the commit its branch is at, which becomes its tip.
    ///
    /// A new thread whose worktree cannot be made goes from the record, and the branch
    /// `git worktree add` made for it with it ([`thread::make`]). An evicted
    /// thread is marked open only once its worktree is made: a quit between the two leaves it
    /// evicted with its worktree, which its next run takes back, and one whose worktree cannot
    /// be made stays evicted.
    pub(super) fn make_worktree(&self, pending: &Pending) -> Result<Option<String>> {
        #[cfg(test)]
        self.pass_making_gate();

        let thread = &pending.thread;
        let remake = matches!(pending.worktree, Worktree::Remake { .. });
        // A remade thread is marked open once its worktree is there: a quit between the two
        // leaves it evicted with its worktree, which its next run takes back
        // ([`Runner::open_thread`]), never open with none.
        let made = self
            .free_disk(&thread.id)
            .and_then(|()| thread::make(&self.repo, thread))
            .and_then(|given| {
                if remake {
                    thread::update(&self.repo, &thread.id, |stored| {
                        stored.state = State::Open;
                    })?;
                }
                Ok(given)
            });
        let given = match made {
            Ok(given) => given,
            Err(error) => {
                if !remake {
                    self.drop_new_thread(&thread.id);
                }

                return Err(error);
            }
        };
        // A remade worktree replaces the list its first one left.
        if remake || !given.skipped.is_empty() || !given.cloned.is_empty() {
            drop(thread::update(&self.repo, &thread.id, |stored| {
                stored.given(given);
            }));
        }

        if !remake {
            return Ok(None);
        }

        // Commits nothing in a fresh checkout: reads the commit it is at, and records it as the
        // tip, as every run of an open thread starts ([`Runner::place`]).
        self.commit_worktree(&pending.run, thread, Point::Before, None)
            .map(Some)
    }

    /// Commits everything in `thread`'s worktree for `run` at `point` ([`Repo::commit_all`])
    /// and returns the commit the worktree is then at, which becomes the thread's tip: a
    /// snapshot is a commit on the thread's branch. Before a run too, since a commit of work
    /// left in the worktree moves the branch, and a run that then never starts takes no
    /// snapshot after it. `opened` is the worktree when the caller opened it already
    /// ([`Runner::place`]): the record's write then marks the thread's latest run as now too.
    ///
    /// # Errors
    ///
    /// [`Error::NoHome`]; as [`thread::open`]; the errors of [`Repo::commit_all`], the work then
    /// left uncommitted in the worktree; and of [`thread::update`], the commit then made but the
    /// record's tip left behind it.
    pub(super) fn commit_worktree(
        &self,
        run: &Run,
        thread: &Thread,
        point: Point,
        opened: Option<Repo>,
    ) -> Result<String> {
        let header = run.state().header.clone();
        let pipeline_label = self.pipeline_commit_label(&header.id);
        let message = commit_message(&header, point, pipeline_label.as_deref());
        let touch_last_run = matches!(point, Point::Before) && opened.is_some();
        let repo = if let Some(repo) = opened {
            repo
        } else {
            let home = self.home.as_deref().ok_or(Error::NoHome)?;
            thread::open(&self.repo, home, thread)?
        };
        thread::check_commits_to(&repo, thread)?;

        // A merge of Postil's that waits for its conflicts to be resolved cannot be committed:
        // the run then starts from the commit the merge started on (`run/conflicts.rs`).
        let waiting = if point == Point::Before {
            let waits = super::conflicts::waits_at(&repo, &header)?;
            if let Some(notice) = waits.notice {
                // Said on the run, which goes on: the engineer learns where their edits are.
                run.state().problem.get_or_insert(notice);
            }
            waits.head
        } else {
            None
        };
        let commit = if let Some(head) = waiting {
            head
        } else if let Some(stderr) = super::conflicts::blocks_commit(&repo) {
            return Err(Error::Git {
                command: "commit".to_owned(),
                stderr,
            });
        } else {
            if let Err(refused) = thread::check_can_commit(&repo, thread)
                && !repo.changed()?.is_empty()
            {
                return Err(refused);
            }

            let commit = repo.commit_all(&message)?;
            // The commit concluded the merge, when one was under way: its note goes now.
            super::conflicts::settle(&repo);
            commit
        };
        thread::update(&self.repo, &thread.id, |stored| {
            stored.tip.clone_from(&commit);
            if touch_last_run {
                stored.last_run = thread::now();
            }
        })?;

        Ok(commit)
    }

    /// Records the snapshot after `run`, in `thread`, as its turn ends: only while it is live,
    /// has the one before and not yet one after, so an agent that exits after its run ended
    /// adds none. The first caller claims it under the run's state, so a forced Stop and the
    /// turn's end arriving together commit once; the other waits for that commit, so the run
    /// it then ends has its snapshot, and lets go of its worktree only once git is done.
    pub(super) fn record_end_snapshot(&self, run: &Run, thread: &Thread) {
        let wanted = {
            // One that another caller takes is waited for: the run is ended after it.
            let mut state = run.wait_while(|state| state.after_busy);
            let wanted = state.live()
                && !state.after_claimed
                && state.snapshot(Point::Before).is_some()
                && state.snapshot(Point::After).is_none();
            state.after_claimed |= wanted;
            state.after_busy = wanted;
            wanted
        };
        if wanted {
            // Whatever becomes of it, those who wait for `after_busy` must go on.
            let _taking = TakingSnapshot(run);
            let committed = panics::catch(|| self.commit_worktree(run, thread, Point::After, None))
                .unwrap_or_else(|problem| Err(Error::Internal(problem)));
            #[cfg(test)]
            self.panic_if("snapshot");
            match committed {
                Ok(commit) => run.record_snapshot(Point::After, commit),
                Err(error) => no_snapshot(run, &error),
            }
        }
    }

    /// Writes a new thread for run `run`'s record, starting at commit `fork` and named from
    /// `title`.
    pub(super) fn new_thread(
        &self,
        run: &Run,
        fork: &str,
        title: &str,
        (mode, untrusted): (Mode, bool),
    ) -> Result<Thread> {
        let id = run.state().header.id.clone();
        let mut thread = thread::plan(&self.repo, self.home.as_deref(), &id, fork, title)?;
        thread.mode = mode;
        thread.untrusted = untrusted;
        thread::add(&self.repo, &thread)?;

        Ok(thread)
    }

    /// Marks the notes `ids` sent in `run`. A note that cannot be marked would be sent again
    /// by mistake later, so the run says so.
    pub(super) fn mark_sent(&self, run: &Run, ids: &[String]) {
        let (id, prompt) = {
            let state = run.state();
            (state.header.id.clone(), state.header.prompt.clone())
        };
        if let Err(error) = notes::mark_sent(&self.repo, ids, &id, &prompt) {
            run.state().problem.get_or_insert(format!(
                "the notes were sent but could not be marked sent: {}",
                error_chain(&error)
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exited() -> Event {
        Event::Exited {
            stderr: "gone".to_owned(),
        }
    }

    /// An exit is held back until the reopen succeeds, and for good when it fails: the gate
    /// is never opened then, so an exit the reader reports after the failure is held too.
    #[test]
    fn an_exit_passes_the_gate_only_once_a_reopen_succeeded() {
        let failed = ExitGate::new();
        assert!(failed.pass(exited()).is_none());
        assert!(failed.pass(exited()).is_none(), "an exit after the failure");

        let unreadable = Event::Unreadable("odd".to_owned());
        assert!(failed.pass(unreadable).is_some(), "only an exit is held");

        let succeeded = ExitGate::new();
        assert!(succeeded.pass(exited()).is_none());
        assert!(matches!(succeeded.open(), Some(Event::Exited { .. })));
        assert!(succeeded.open().is_none(), "given back once");
        assert!(
            succeeded.pass(exited()).is_some(),
            "an exit after the success"
        );
    }
}
