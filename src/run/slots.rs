//! Per-thread agent slots, launch reservations, and run-launch parameters for
//! [`super::Runner`].

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use crate::acp::{Agent, Stopper};
use crate::agents::AgentChoice;
use crate::error::{Error, Result};
use crate::notes::Prompt;
use crate::review::{Finding, Stage, Work};
use crate::run::log::{InThread, MAX_LIVE, Origin, Run, run_number};
use crate::run::resume::ReopenFrom;
use crate::settings::TeamMemory;
use crate::skills::{SkillAccess, SkillTask};
use crate::thread::{Mode, Thread};

/// What a runner holds now: a slot per thread this window ran in.
#[derive(Debug, Default)]
pub(super) struct Slots {
    /// By thread id, its first run's.
    pub(super) by_thread: HashMap<String, Slot>,
    /// This window's latest run, which `GET api/run` follows.
    pub(super) latest: Option<Arc<Run>>,
    /// Counts launches, to tell which kept agent was used least recently ([`Slot::used`]).
    pub(super) launches: u64,
    /// Set while an analysis run is being created outside `slots`, so a second concurrent
    /// analysis cannot slip past [`Slots::analyzing`].
    pub(super) launching_analysis: bool,
    /// Note ids currently being launched outside `slots`, so a concurrent send of the same note
    /// is refused by [`Slots::refuse_carried`].
    pub(super) launching_notes: HashSet<String>,
    /// Set when the project closed: an agent that finishes starting afterwards is stopped.
    pub(super) closed: bool,
}

/// One thread's runs in this window, and the agent kept between them.
#[derive(Debug)]
pub(super) struct Slot {
    pub(super) agent: Held,
    /// Counts the agents this slot let go. An agent's events and its start carry the number
    /// it was started with: when it differs, the agent was replaced, stopped, or its run
    /// cancelled, and what it reports is dropped.
    pub(super) generation: u64,
    /// The thread's latest run in this window.
    pub(super) run: Option<Arc<Run>>,
    /// The thread, as read at its latest launch: the agent's working directory is its
    /// worktree.
    pub(super) thread: Thread,
    /// Whether the start thread is making the thread's worktree (`git worktree add`, the
    /// clones), from the launch until it is made or fails. Git writes the worktree meanwhile,
    /// so a commit, a run or an ending there could act on a half-made checkout: the slot counts
    /// as busy, and the run stays live, holding the thread's lock, past a Stop or a close,
    /// until the start thread ends it. Making cannot be cut short.
    pub(super) making: bool,
    /// Whether `Runner::advance` is preparing the next review stage outside `self.slots()`:
    /// keeps `Slot::busy()` true so `seal_if_idle`, `end_thread`, or concurrent turns cannot
    /// race with the stage transition.
    pub(super) advancing: bool,
    /// Whether `Runner::launch` is creating the run log and committing the pre-run worktree
    /// outside `self.slots()`: keeps `Slot::busy()` true without holding `slots` across file
    /// locks or git subprocesses (preserving lock order `hold_thread_lock -> slots`).
    pub(super) launching: bool,
    /// [`Slots::launches`] at the slot's latest launch.
    pub(super) used: u64,
    /// The review under way, while its stages run one after another; cleared when a stage
    /// does not end well or reports edits it may not make, when the engineer stops it, by a
    /// send, when the project closes, and when the last stage ends; `advance` takes it to
    /// start the next stage. From a stage's end until `advance` starts the next one, `stage`
    /// is the stage to start, not the slot's run's: a late event from the ended agent no
    /// longer ends the review.
    pub(super) chain: Option<Chain>,
}

/// A review under way (`review.rs`): the stage now running, the reviewers, what they review,
/// and the findings proposed so far. Its `Debug` counts the findings: their text quotes code.
pub(super) struct Chain {
    pub(super) stage: Stage,
    pub(super) reviewers: Vec<AgentChoice>,
    pub(super) work: Work,
    /// The reviewed run's notes: a review run carries them, so it goes with them when the
    /// last is deleted.
    pub(super) notes: Vec<String>,
    /// The files the reviewed run changed, linked in each reviewer's prompt.
    pub(super) files: Vec<String>,
    pub(super) findings: Vec<Finding>,
    /// Whether each stage's agent gets team memory, as the settings said when the review began.
    pub(super) memory: TeamMemory,
}

impl fmt::Debug for Chain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chain")
            .field("stage", &self.stage)
            .field("reviewers", &self.reviewers)
            .field("work", &self.work)
            .field("findings", &self.findings.len())
            .finish_non_exhaustive()
    }
}

/// The runner's agent: none, one starting, or one ready and kept between runs.
#[derive(Debug, Default)]
pub(super) enum Held {
    #[default]
    None,
    /// Its process runs and its session is being opened, on the start thread.
    Starting(Stopper),
    /// Its session is open; it is kept for the next run while it is the one chosen.
    Ready {
        choice: AgentChoice,
        agent: Agent,
        /// Whether its session got hippius-mem's server: a memory draft never goes to it then
        /// (`Runner::draft`).
        memory: TeamMemory,
    },
}

impl Slots {
    /// Whether the agent started in thread `thread` as number `generation` was let go
    /// meanwhile: replaced, stopped, its thread ended, or the project closed.
    pub(super) fn let_go(&self, thread: &str, generation: u64) -> bool {
        self.closed
            || self
                .by_thread
                .get(thread)
                .is_none_or(|slot| slot.generation != generation)
    }

    /// The slot whose latest run is `run` (`R2`), if that run is live.
    pub(super) fn live_slot(&mut self, run: &str) -> Option<&mut Slot> {
        self.by_thread.values_mut().find(|slot| {
            slot.run.as_ref().is_some_and(|own| {
                let state = own.state();
                state.live() && state.header.id == run
            })
        })
    }

    /// Refuses a send of the notes `ids` while a live run of this window carries one of them,
    /// naming the first such note and its run.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] saying which note is in which run.
    pub(super) fn refuse_carried(&self, ids: &[String]) -> Result<()> {
        if let Some(note) = ids.iter().find(|id| self.launching_notes.contains(*id)) {
            return Err(Error::BadRequest(format!(
                "{note} is already being sent: wait for it, or stop it"
            )));
        }
        let carried = self
            .by_thread
            .values()
            .filter_map(|slot| slot.run.as_ref())
            .find_map(|run| {
                let state = run.state();
                let note = ids.iter().find(|id| state.header.notes.contains(id))?;
                state.live().then(|| {
                    Error::BadRequest(format!(
                        "{note} is in {}, which is under way: wait for it, or stop it",
                        state.header.id
                    ))
                })
            });
        carried.map_or(Ok(()), Err)
    }

    /// The live run of notes of this window started most recently, if any: the latest run once
    /// the one before is gone. An analysis run and a memory draft are never the latest: the Run
    /// tab lists runs of notes.
    pub(super) fn newest_live(&self) -> Option<Arc<Run>> {
        self.by_thread
            .values()
            .filter_map(|slot| slot.run.as_ref())
            .filter(|run| {
                let state = run.state();
                state.live()
                    && state.header.analysis.is_none()
                    && state.header.remember.is_none()
                    && state.header.plan.is_none()
            })
            .max_by_key(|run| run_number(&run.state().header.id))
            .cloned()
    }

    /// Whether any thread of this window is busy ([`Slot::busy`]).
    pub(super) fn busy(&self) -> bool {
        self.by_thread.values().any(Slot::busy)
    }

    /// Whether an analysis run of this window is under way, launching, or its worktree is being
    /// made.
    pub(super) fn analyzing(&self) -> bool {
        self.launching_analysis
            || self.by_thread.values().any(|slot| {
                slot.run.as_ref().is_some_and(|run| {
                    let state = run.state();
                    state.header.analysis.is_some() && (state.live() || slot.making)
                })
            })
    }

    /// Whether `thread` holds a live ready agent matching `choice`.
    pub(super) fn has_live_agent(&self, thread: &str, choice: &AgentChoice) -> bool {
        self.by_thread.get(thread).is_some_and(|slot| {
            let Held::Ready {
                choice: kept,
                agent: live,
                ..
            } = &slot.agent
            else {
                return false;
            };
            kept == choice && live.is_alive()
        })
    }

    /// Before a fresh agent starts in `thread`, lets go of the agent of the idle slot used
    /// least recently when the other threads hold `MAX_LIVE - 1` agents or more, so this
    /// window holds at most [`MAX_LIVE`]: an idle agent is a process of a few hundred MB kept
    /// only for its thread's next follow-up, which a fresh agent can take with the
    /// conversation so far. Runs in other windows hold no agent here, so only this window's
    /// are counted. A busy slot keeps its agent: a review between two stages is busy with no
    /// live run, so the window can hold one agent more until a later launch.
    #[must_use = "drop the released agent after the slots' lock: dropping it waits for its process"]
    pub(super) fn make_room(&mut self, thread: &str) -> Held {
        let others = self
            .by_thread
            .iter()
            .filter(|(id, slot)| id.as_str() != thread && !matches!(slot.agent, Held::None))
            .count();
        if others < MAX_LIVE - 1 {
            return Held::None;
        }
        self.by_thread
            .iter_mut()
            .filter(|(id, slot)| {
                id.as_str() != thread && !slot.busy() && !matches!(slot.agent, Held::None)
            })
            .min_by_key(|(_, slot)| slot.used)
            .map_or(Held::None, |(_, slot)| slot.release())
    }
}

impl Slot {
    pub(super) fn new(thread: Thread) -> Self {
        Self {
            agent: Held::None,
            generation: 0,
            run: None,
            thread,
            making: false,
            advancing: false,
            launching: false,
            used: 0,
            chain: None,
        }
    }

    /// Lets the agent go: a starting one is stopped here, under the caller's lock (that waits
    /// for `/bin/kill`, milliseconds), and anything either would still report is dropped. The
    /// caller drops the returned agent after releasing the slots' lock, which stops a ready
    /// one.
    #[must_use = "drop the released agent after the slots' lock: dropping it waits for its process"]
    pub(super) fn release(&mut self) -> Held {
        if let Held::Starting(stopper) = &self.agent {
            stopper.stop();
        }
        self.generation += 1;
        std::mem::take(&mut self.agent)
    }

    /// [`Runner::busy`]: a run under way, a review between two stages, or a worktree being
    /// made.
    pub(super) fn busy(&self) -> bool {
        if self.making || self.advancing || self.launching {
            return true;
        }
        let Some(run) = &self.run else {
            return false;
        };
        let state = run.state();
        // Between two stages `decide` has moved the chain on to the next one, so it names
        // another stage than the run that ended. A stage whose agent failed to start ended
        // with the chain still on it: no stage follows that one.
        state.live()
            || self
                .chain
                .as_ref()
                .is_some_and(|chain| state.header.review.as_ref() != Some(&chain.stage))
    }
}

/// How [`Runner::analyze_checked`] answered.
#[derive(Debug)]
pub(crate) enum StartedUpdate {
    /// Run `run` started, and `checked` moved to the commit it starts from, which people know
    /// by `commit`, its short id.
    Started { run: String, commit: String },
    /// Another window moved `checked` first, and started the update there.
    AlreadyChecked,
    /// The run could not start, for the reason given; `checked` stays, so the next check tries
    /// again.
    Blocked(String),
}

/// The refusal of an analysis run while one of this window is under way.
pub(super) fn analysis_under_way() -> Error {
    Error::AnalysisRefused(
        "an analysis of this window is under way: wait for it, or stop it".to_owned(),
    )
}

/// A send that waits for its agent to start.
#[derive(Debug)]
pub(super) struct Pending {
    pub(super) agent: AgentChoice,
    pub(super) run: Arc<Run>,
    pub(super) ids: Vec<String>,
    pub(super) prompt: Prompt,
    /// Whether the agent gets team memory. The prompt was built with the line about it when
    /// hippius-mem was Ready as the run was sent ([`Runner::prompt_memory`]); the start gives
    /// the line to an agent that got the server, and only to it.
    pub(super) memory: TeamMemory,
    pub(super) generation: u64,
    /// The thread the agent works in.
    pub(super) thread: Thread,
    pub(super) worktree: Worktree,
    /// For a review's first stage, the reviewed run's snapshots: its start recalls the team
    /// memories for the review ([`Runner::recall_for_review`]).
    pub(super) review_recall: Option<ReviewSnapshots>,
    /// Workflow task and access mode for reconciling skill directives against live ACP commands.
    pub(super) skill_task: Option<(SkillTask, SkillAccess)>,
    /// True when the worktree holds an untrusted checkout (e.g., a GitHub PR head).
    pub(super) untrusted_checkout: bool,
    /// The thread's session to reopen in place of a new one ([`Conversation::Reopen`]).
    pub(super) reopen: Option<Box<ReopenFrom>>,
}

/// The snapshots taken before and after a reviewed run, when it has them: the paths that
/// differ between them are the ones it changed, a command's edits included.
#[derive(Debug)]
pub(super) struct ReviewSnapshots {
    pub(super) before: Option<String>,
    pub(super) after: Option<String>,
}

/// Whether a run's worktree is still to be made, on the start thread, before its agent.
#[derive(Debug)]
pub(super) enum Worktree {
    /// A new thread's, on a new branch: a worktree that cannot be made takes the thread out
    /// of the record. The run records the fork commit as its snapshot before when `snapshot`
    /// (its thread works).
    Make {
        snapshot: bool,
    },
    /// An evicted thread's, again from its branch. The run records the commit it starts from
    /// as its snapshot before when `snapshot` (it may change files).
    Remake {
        snapshot: bool,
    },
    Made,
}

/// A run for [`Runner::launch`] to start. What it carries and sends, its [`Content`], is
/// passed beside it: an ask's exists only once the run has its place.
#[derive(Debug)]
pub(super) struct NewRun {
    pub(super) agent: AgentChoice,
    pub(super) origin: Origin,
    pub(super) conversation: Conversation,
    /// Whether a fresh agent gets team memory; a kept one has the session it had.
    pub(super) memory: TeamMemory,
    /// The review the run is a stage of, which becomes the one under way; `None` ends the
    /// review under way, if any.
    pub(super) review: Option<Chain>,
    /// As [`Pending::review_recall`].
    pub(super) review_recall: Option<ReviewSnapshots>,
    /// Forces this individual stage to run read-only even inside a `Mode::Work` thread (e.g.,
    /// Hard Lane Planner / Plan Judge / Reviewers).
    pub(super) stage_read_only: bool,
    /// Workflow task and access mode for reconciling skill directives against live ACP commands.
    pub(super) skill_task: Option<(SkillTask, SkillAccess)>,
    /// True when the worktree holds an untrusted checkout (e.g., a GitHub PR head).
    pub(super) untrusted_checkout: bool,
    /// Note ids reserved in `Slots::launching_notes` while `launch` runs outside `slots`.
    pub(super) reserve_notes: Vec<String>,
    pub(super) place: Place,
}

/// The notes a launched run carries, in its header (it goes with the last of them), and the
/// prompt it sends.
#[derive(Debug)]
pub(super) struct Content {
    pub(super) notes: Vec<String>,
    pub(super) prompt: Prompt,
}

/// A run whose log [`Runner::create_run`] made: the prompt it sends, and the notes it marks
/// sent once its agent takes the turn.
#[derive(Debug)]
pub(super) struct Created {
    pub(super) run: Arc<Run>,
    pub(super) prompt: Prompt,
    pub(super) marks: Vec<String>,
}

/// Which thread a launched run works in.
#[derive(Debug)]
pub(super) enum Place {
    /// A new thread in `mode`, started at commit `fork` and named from `title`, its first
    /// note's text.
    New {
        fork: String,
        title: String,
        mode: Mode,
    },
    /// The open thread with this record's id, whose worktree is on disk: read again by
    /// `launch` once it holds the thread's lock, as ending a thread does, so another window
    /// cannot end or forget it in between. Only its mode, which never changes, is taken from
    /// this record.
    Open(Box<Thread>),
}

impl Place {
    /// The mode of the thread the run works in.
    pub(super) fn mode(&self) -> Mode {
        match self {
            Self::New { mode, .. } => *mode,
            Self::Open(thread) => thread.mode,
        }
    }

    /// The thread whose lock the run takes ([`Run::create`]).
    pub(super) fn in_thread(&self) -> InThread<'_> {
        match self {
            Self::New { .. } => InThread::New,
            Self::Open(thread) => InThread::Open(&thread.id),
        }
    }
}

/// Which agent a launched run goes to.
#[derive(Debug)]
pub(super) enum Conversation {
    /// The kept agent, whose conversation the run continues, when it is the run's agent and
    /// alive; otherwise a fresh one. A follow-up checks the same, under the same lock, to
    /// choose its prompt.
    Kept,
    /// A fresh agent, which replaces the kept one.
    Fresh,
    /// A fresh agent's process, which reopens the thread's kept session (`run/resume.rs`), or
    /// opens a new one and gets the prompt for one when that fails.
    Reopen(Box<ReopenFrom>),
}
