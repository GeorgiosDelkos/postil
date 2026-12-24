//! The run log: one [`Run`], its state in memory and its file on disk, and how the page sees
//! it ([`RunView`]). The runner (`run.rs`) creates runs, records what the agent reports, and
//! reads old runs back through this module.
//!
//! Each run is a file, `<git dir>/postil/runs/R<n>.jsonl`, written as the run goes: a header
//! line (which agent, which notes, the prompt), then one line per [`Entry`]. The owner chose
//! on 2026-11-23 to keep runs on disk, so a run survives a restart and scripts can read it.
//! The log is append-only: a tool call's later changes are their own entries, and the page
//! folds them into the call. A run id is claimed by creating its file, so two windows on one
//! working tree never share one.
//!
//! Entries go whole to a file opened for appending, and nothing is synced: the log is a record
//! for the engineer, and a crash costs at most its last lines, while syncing on every streamed
//! message part would cost a disk flush each. The parts of a message or a thought, which
//! stream a few words at a time, are buffered (8 KiB) and go out with the next other entry,
//! which is written at once; the buffer holds whole lines only, so another window reading a
//! live run sees whole entries, just later. After a failed write the log is not written again,
//! so a torn line can only be the last one, and the run says the log is incomplete.
//!
//! The app never rewrites a log. It reads logs to show runs, and deletes one with the last of
//! its notes (`Runner::delete_runs_without_notes`). `runs/active.lock` also holds the highest
//! run number ever given, so a deleted run's number is not given again unless a crash loses
//! the counter (`last_run`). A log with no end is shown as unfinished: the app crashed or was
//! killed while it ran, or another window is running it. Closing the project or quitting ends
//! a run under way as failed (`Runner::close`).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[cfg(test)]
use crate::acp::ContentBlock;
use crate::acp::{
    Event, PermissionKind, PlanEntryStatus, PromptUsage, SessionUpdate, StopReason,
    ToolCallContent, ToolCallStatus, ToolKind, TurnEnd, UsageCost,
};
use crate::analysis::AnalysisRun;
use crate::effort::{EffortChoice, EffortRan};
use crate::error::{Error, Result};
use crate::notes;
use crate::report::Report;
use crate::review::{Diff, Finding, MemoryBlock, Stage, Work};
use crate::run::FORCE_AFTER;
use crate::run::evidence::Evidence;
use crate::sync::lock;
use crate::usage::ledger::{self, LedgerRecord, LedgerSink, RECORD_VERSION, RunOrigin, RunOutcome};
use crate::usage::now_secs;

/// How long a send waits for a thread's lock before it reports another window's run
/// ([`take_lock`]). Arbitrary: far longer than a fork-to-exec window, short
/// enough that a refused send answers at once.
const LOCK_PATIENCE: Duration = Duration::from_millis(200);

/// How long `runs/active.lock` is waited for: past the longest another window holds it
/// ([`hold_run_lock`]).
const ACTIVE_LOCK_PATIENCE: Duration = LOCK_PATIENCE
    .saturating_mul(2)
    .saturating_add(crate::files::LOCK_WAIT)
    .saturating_add(Duration::from_secs(1));

/// The most runs live at once in one repository, across windows (docs/design.md, "Keeping
/// the disk in bounds"). Arbitrary: the engineer reads every result, and more at once is more
/// than one person follows.
pub(super) const MAX_LIVE: usize = 3;

/// What a new run's header says before the run has an id, which [`Run::create`] gives it.
#[derive(Debug)]
pub(super) struct Opening<'a> {
    /// The agent's name, as the settings give it.
    pub(super) agent: &'a str,
    /// The effort the run asks for.
    pub(super) effort: EffortChoice,
    /// The notes the run carries: it goes with the last of them.
    pub(super) notes: Vec<String>,
    /// The prompt's text as it is built when the run is sent. The agent receives it without
    /// the line about team memory, or with it, when the run's start finds otherwise
    /// (`Runner::start`); a review's first stage receives it with the review's team memories,
    /// which its start recalls after this is logged (`Runner::recall_for_review`).
    pub(super) prompt: String,
    pub(super) origin: Origin,
    /// Whether the run's thread only reads ([`Header::read_only`]).
    pub(super) read_only: bool,
}

/// The thread a new run works in, whose lock it holds while live.
#[derive(Debug, Clone, Copy)]
pub(super) enum InThread<'a> {
    /// A new thread, whose id is the run's own.
    New,
    /// The open thread of this id.
    Open(&'a str),
}

/// The run log's format version, in its header line. A log of another version is not read, as
/// one that does not parse is not ([`parse_header`]), save one of
/// [`LOG_VERSION_BEFORE_EFFORT`].
const LOG_VERSION: u32 = 11;

/// The older version read too: its header lacks only `effort`, as did every run's of its time.
const LOG_VERSION_BEFORE_EFFORT: u32 = 10;

/// How many times a run's agent that ended its turn on a refusal is asked to go on
/// ([`Entry::GoOnAsked`]): an agent that keeps asking for what is refused ends its run.
pub(crate) const GO_ON_LIMIT: usize = 3;

/// One run and its log.
pub(crate) struct Run {
    file: PathBuf,
    /// Where a summary record is appended once this run finishes, when configured.
    usage: Option<LedgerSink>,
    /// The run as it stands. A poisoned lock is taken as it is, by choice: `RunState::apply`
    /// and [`Run::write`] update the summary and the entries, so a panic midway can leave
    /// them out of step, but refusing the lock would make every later request that touches
    /// the run panic too, and a run shown out of step is the smaller harm.
    state: Mutex<RunState>,
    /// Told when git work in the run's worktree that others wait for ends ([`Run::wait_while`]).
    git_done: Condvar,
}

/// What the agent reported about a live run's usage, kept in memory until the run ends.
#[derive(Debug, Default)]
struct RunUsage {
    /// The token counts of the prompt reply, which ends the turn.
    tokens: Option<PromptUsage>,
    /// What this turn alone cost, when the prompt reply reported it (Grok's `_meta`).
    direct_cost: Option<UsageCost>,
    context_used: Option<u64>,
    context_size: Option<u64>,
    /// The session's cumulative cost before this turn began (a kept agent on a follow-up).
    cost_baseline: Option<UsageCost>,
    /// How full the session's context window was when the turn before ended (a kept agent on a
    /// follow-up): shown until the agent reports again. Never written to the ledger, which
    /// records only what this turn reported.
    context_baseline: Option<ContextFill>,
    /// The session's latest cumulative cost reported during this turn.
    cost: Option<UsageCost>,
}

impl RunUsage {
    fn record_update(&mut self, used: Option<u64>, size: Option<u64>, cost: Option<UsageCost>) {
        if let Some(used) = used {
            self.context_used = Some(used);
        }
        if let Some(size) = size {
            self.context_size = Some(size);
        }
        if let Some(cost) = cost.filter(valid_cost) {
            self.cost = Some(cost);
        }
    }

    /// The context window as last reported, when both its fill and its size are known, else
    /// as the turn before left it.
    fn context(&self) -> Option<ContextFill> {
        match (self.context_used, self.context_size) {
            (Some(used), Some(size)) if size > 0 => Some(ContextFill { used, size }),
            _ => self.context_baseline,
        }
    }

    /// Adds what the prompt reply that ended a turn reported to what the run's turns before it
    /// did: a run is one turn, or two when its author was asked again for its report
    /// ([`Entry::ReportAsked`]). A cost in another currency than the one before replaces it.
    fn record_turn(&mut self, tokens: Option<PromptUsage>, cost: Option<UsageCost>) {
        if let Some(tokens) = tokens {
            self.tokens = Some(self.tokens.map_or(tokens, |before| before.plus(tokens)));
        }
        if let Some(cost) = cost.filter(valid_cost) {
            self.direct_cost = Some(match self.direct_cost.take() {
                Some(before) if before.currency == cost.currency => UsageCost {
                    amount: before.amount + cost.amount,
                    currency: cost.currency,
                },
                _ => cost,
            });
        }
    }

    /// What this turn alone cost: the per-turn cost reported on the prompt reply when given,
    /// else the session's cumulative cost less `cost_baseline`. `None` when the cumulative
    /// figures cannot be compared (another currency, or a cumulative cost that went down, as
    /// a rounded or reset meter does): recording the whole session's cost would count the
    /// earlier turns twice.
    fn turn_cost(&self) -> Option<UsageCost> {
        if let Some(cost) = &self.direct_cost {
            return Some(cost.clone());
        }
        let cost = self.cost.as_ref()?;
        match &self.cost_baseline {
            None => Some(cost.clone()),
            Some(base) if base.currency == cost.currency && cost.amount >= base.amount => {
                Some(UsageCost {
                    amount: cost.amount - base.amount,
                    currency: cost.currency.clone(),
                })
            }
            Some(_) => None,
        }
    }

    /// Latest known cumulative session cost for a follow-up that reuses this session. When
    /// only per-turn costs (`direct_cost`) were reported, `cost_baseline` plus this turn's
    /// cost: the follow-up takes it as its baseline, so a later `usage_update` on the same
    /// session cannot count this turn again. Changes nothing.
    fn session_cost(&self) -> Option<UsageCost> {
        if let Some(cost) = &self.cost {
            return Some(cost.clone());
        }
        match (&self.cost_baseline, &self.direct_cost) {
            (None, direct) => direct.clone(),
            (Some(base), None) => Some(base.clone()),
            (Some(base), Some(direct)) if base.currency == direct.currency => Some(UsageCost {
                amount: base.amount + direct.amount,
                currency: base.currency.clone(),
            }),
            (Some(_), Some(_)) => None,
        }
    }
}

fn valid_cost(cost: &UsageCost) -> bool {
    cost.amount.is_finite() && cost.amount >= 0.0 && !cost.currency.is_empty()
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is a fact of its own, set once by its own caller; no two make one state"
)]
pub(super) struct RunState {
    pub(super) header: Header,
    entries: Vec<Entry>,
    /// When each of `entries` was recorded, at the same index ([`Stamped::at`]).
    times: Vec<Option<u64>>,
    /// The log, open for appending while live; `None` after it ended or a write failed.
    log: Option<std::io::BufWriter<File>>,
    /// Reusable serialization buffer for `Run::write`, avoiding a `Vec<u8>` allocation per entry.
    write_buf: Vec<u8>,
    /// The exclusive lock on its thread's `threads/<id>.lock` ([`hold_thread_lock`]), held
    /// from the run's creation until it ends: whether it is held is whether the run is live
    /// (`RunState::live`). A log read from disk has none.
    lock: Option<File>,
    // Kept as each entry is recorded, so a status needs no scan of the entries.
    /// When the run ended, from the entry that ended it. `None` while it has not, and for a
    /// log written before entries had times.
    ended_at: Option<u64>,
    pub(super) started: bool,
    cancel_requested: bool,
    /// When this process asked the agent to stop, for [`FORCE_AFTER`]. Not logged.
    pub(super) cancel_asked: Option<Instant>,
    /// When the agent was last heard from, whatever it said; when the run was made, before it was.
    /// Not logged.
    pub(super) heard_at: Instant,
    /// The permission requests the engineer answered on the page (`Runner::answer`), not a
    /// gate of Postil's: a rejection among them is the engineer's, and its agent is not told
    /// that Postil refused the call ([`RunState::stopped_on_refusal`]). Not logged: only a
    /// live run's agent is asked to go on.
    pub(super) answered_by_engineer: HashSet<usize>,
    /// Set by the first caller that takes the snapshot after the run (the turn's end on the
    /// reader thread, a forced Stop, a close), so only it commits: two `git commit`s in one
    /// worktree at once would fail on its index lock. Not logged.
    pub(super) after_claimed: bool,
    /// While the caller that claimed the snapshot after the run takes it. Another that would
    /// end the run waits for it ([`Run::wait_while`]): ended first, the run would let go of
    /// its thread's lock with git still committing in the worktree, and drop the snapshot.
    /// Not logged.
    pub(super) after_busy: bool,
    /// While a read-only run's worktree is checked and put back (`run.rs`,
    /// `undo_read_only`): the turn's end and a forced Stop or a close may both ask, and two
    /// at once in one worktree would fail on git's index lock. Not logged.
    pub(super) undo_busy: bool,
    /// Set by the first caller that ends the run while it holds the thread's lock for work
    /// after the agent's turn: an analysis run's merge (`run.rs`, `finish_analysis`), a forced
    /// Stop, or a close ([`Run::claim_end`]). The others leave the end to it: a forced Stop
    /// that logged the end during the merge would release the thread's lock, and the thread's
    /// worktree would be freed under the merge's reads. Not logged.
    end_claimed: bool,
    /// True once one caller has claimed [`Runner::end_analysis_thread`] for this finished run so
    /// concurrent close/cancel/start cleanups do not race on `hold_thread_lock` and poison
    /// `problem`. Not logged.
    pub(super) thread_ending: bool,
    /// The notes sent, until the agent shows it took the turn; then they are marked sent.
    pub(super) unmarked: Option<Vec<String>>,
    /// The underlying model id the agent reported for its session, if any.
    model: Option<String>,
    /// The effort in effect ([`Entry::Effort`]); empty when the agent reports none.
    pub(super) effort: EffortRan,
    /// Usage metrics reported by the agent during this run.
    usage: RunUsage,
    end: Option<Status>,
    // Sets: a cancel can log a request's answer before the request itself.
    requested: BTreeSet<usize>,
    answered: BTreeSet<usize>,
    /// Each tool call's kind as last reported, by call id. An update need not name its call's
    /// kind (Claude's adapter names it only on the call, Grok only on an update), and only an
    /// execute call's command is kept ([`entry_of`]).
    kinds: HashMap<String, ToolKind>,
    /// What was seen of each tool call, by call id: whether the agent asked for it, and what
    /// it ran ([`RunState::watch_call`]). Only of this process's own run.
    calls: HashMap<String, SeenCall>,
    /// Each tool call's output as last recorded, by call id: see
    /// [`RunState::without_repeated_output`]. Only of this process's own run.
    outputs: HashMap<String, Recorded>,
    /// Why the log is incomplete, the notes were not marked sent, or a review stopped here.
    pub(super) problem: Option<String>,
    /// Why the agent started without team memory, when the run was the one to say so
    /// (`memory.rs`, "Agents"). Kept apart from `problem`, whose first text wins: set as the
    /// agent starts, it would hide every later one, and the page reads `problem` as the run's
    /// trouble. Not in the log, as `problem` is not.
    pub(super) memory_notice: Option<String>,
    /// Why a follow-up's earlier conversation could not be reopened, its prompt going to a
    /// new agent told the thread so far (`run/resume.rs`), as its [`Entry::SessionNotice`]
    /// says.
    pub(super) session_notice: Option<String>,
}

/// The first line of a run log.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Header {
    version: u32,
    /// `R1`, `R2`: the log's file name.
    pub(super) id: String,
    /// The agent's name in the settings.
    pub(super) agent: String,
    /// The effort asked for, which a follow-up asks for too. Not the level it came to, which
    /// [`Entry::Effort`] says: a level set again as if picked would outlive a changed model.
    /// Written only when it asks for something.
    #[serde(default, skip_serializing_if = "EffortChoice::asks_nothing")]
    pub(super) effort: EffortChoice,
    /// The ids of the notes sent.
    pub(super) notes: Vec<String>,
    /// The prompt's text as it was built when the run was sent; the agent may have received
    /// it with or without the line about team memory (`Runner::start`). A review's first stage
    /// also received the review's team memories, which this does not hold: they were recalled
    /// after it was logged (`Runner::recall_for_review`). The stages after it hold them.
    pub(super) prompt: String,
    /// Seconds since the Unix epoch.
    started_at: u64,
    /// Set when the run is a reviewer's (`review.rs`): which run it reviews, and its place in
    /// the chain. Absent for a run of notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) review: Option<Stage>,
    /// Set when the run is a follow-up: the run it follows and the engineer's words. Never
    /// set together with `review` ([`Origin`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) follow_up: Option<FollowUp>,
    /// Set when the run's thread only reads (`thread::Mode::Read`): an ask, or a follow-up of
    /// one. Such a run takes no snapshot and reads no report, and every tool call it asks for
    /// but a read is refused. Written only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(super) read_only: bool,
    /// Set when the run is an analysis (`analysis.rs`): what it was asked, which says what its
    /// reply may change. Such a run carries no notes, is read-only, and is not listed with the
    /// runs of notes. Never set together with `review` or `follow_up` ([`Origin`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) analysis: Option<AnalysisRun>,
    /// Set when the run drafts a team memory (`Runner::draft`): the thread's latest turn it
    /// drafts after. Such a run is read-only, whatever its thread's mode, and is not listed with
    /// the runs of notes; its reply ends with the draft ([`RunView::draft`]). Never set together
    /// with `review`, `follow_up` or `analysis` ([`Origin`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) remember: Option<Remember>,
    /// Set when the run is a Planning Mode turn or judge critique (`plans.rs`): the plan id.
    /// Such a run is read-only and is not listed with the runs of notes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) plan: Option<String>,
}

impl Header {
    /// Whether the run only reads: every tool call it asks for but a read is refused, and its
    /// agent starts with no way to the web it would take unasked (`agents::launch_args`).
    /// So does a run whose thread or stage only reads ([`Header::read_only`]), and a reviewer
    /// that proposes, whose review a Stop ending its chain does not make a judge.
    pub(super) fn only_reads(&self) -> bool {
        self.read_only || self.review.as_ref().is_some_and(|stage| !stage.judges())
    }

    /// Whether the run is one of the runs of notes the Run tab lists, a review stage or a
    /// follow-up included: not an analysis, a memory draft or a planning turn.
    pub(super) fn listed(&self) -> bool {
        self.analysis.is_none() && self.remember.is_none() && self.plan.is_none()
    }

    /// Whether the run is no turn of its thread's own conversation: a review stage, an
    /// analysis, a memory draft or a planning turn.
    pub(super) fn is_side_run(&self) -> bool {
        self.review.is_some() || !self.listed()
    }
}

/// What a new run is: a send of notes, a reviewer's stage, a follow-up, an analysis, a
/// memory draft, or a planning session turn. One value, so a header never holds two of them.
#[derive(Debug)]
pub(super) enum Origin {
    Notes,
    Review(Stage),
    FollowUp(FollowUp),
    Analysis(AnalysisRun),
    Remember(Remember),
    Plan(String),
}

/// A memory draft's link to its thread: `of` is the thread's latest turn when the draft was
/// asked for (`R1`, or its latest follow-up).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Remember {
    pub(crate) of: String,
}

/// A finished memory draft, as the Remember dialog reads it: the agent's `{summary, body}`, or
/// why there is none, which the dialog shows above the note's text it falls back to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(crate) enum DraftView {
    Ready { summary: String, body: String },
    Failed { problem: String },
}

/// The block a draft's reply ends with. Other fields are passed over: an agent that adds one
/// still drafted.
#[derive(Deserialize)]
struct DraftBlock {
    summary: String,
    body: String,
}

/// A follow-up run's link to its thread: `of` is the run it follows, `text` what the engineer
/// wrote. The prompt holds more than `text`: a kept agent's ends with the reminder to report
/// (`report::ASK_AGAIN`), and a fresh agent's starts with the thread so far.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct FollowUp {
    pub(super) of: String,
    pub(super) text: String,
}

/// What a run saw of one tool call ([`RunState::watch_call`]).
#[derive(Debug, Clone, Default)]
pub(super) struct SeenCall {
    /// Its kind, as last reported.
    pub(super) kind: Option<ToolKind>,
    /// Its title, as last reported.
    pub(super) title: Option<String>,
    /// Its command line, as an execute call's input last gave it (`storage::command_of`).
    pub(super) command: Option<String>,
    /// Whether the agent asked permission for it.
    asked: bool,
    /// Whether it was returned as unasked already.
    told: bool,
}

/// One thing that happened in a run: a line of its log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Entry {
    /// The agent is up and has the prompt.
    Started,
    /// Part of the agent's reply. Consecutive parts with the same `message` (the agent's
    /// message id, when it sends one) form one message.
    Message {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message: Option<String>,
    },
    /// Part of the agent's reasoning.
    Thought { text: String },
    /// A tool call began.
    Tool {
        id: String,
        title: String,
        tool: ToolKind,
        status: ToolCallStatus,
        places: Vec<Place>,
        output: Vec<Output>,
        /// An execute call's command line ([`command_of`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// A finished execute call's exit code ([`exit_of`]).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit: Option<i64>,
    },
    /// A tool call changed; only the fields that changed are set.
    ToolUpdate {
        id: String,
        title: Option<String>,
        tool: Option<ToolKind>,
        status: Option<ToolCallStatus>,
        places: Option<Vec<Place>>,
        output: Option<Vec<Output>>,
        /// As in [`Entry::Tool`]: set when this change reports it, and it replaces the call's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// As in [`Entry::Tool`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit: Option<i64>,
    },
    /// The agent's plan, whole: each one replaces the last.
    Plan { steps: Vec<Step> },
    /// The agent asks to make a tool call. `request` is the agent's number for it, counting
    /// on across the turns of a kept agent (`acp`, "Permission requests").
    Permission {
        request: usize,
        tool_call: String,
        title: Option<String>,
        options: Vec<Choice>,
    },
    /// A permission request was answered; `option` is `None` when the request closed without
    /// an answer: the run was stopped, or the agent withdrew it. A question closed that way is
    /// logged here too; an answered one is [`Entry::Reply`].
    Answer {
        request: usize,
        option: Option<String>,
    },
    /// The agent asks the engineer a question. `fields` is the form, a JSON Schema object
    /// whose properties are its fields, as the agent sent it; the page draws it.
    Question {
        request: usize,
        message: String,
        fields: Value,
        tool_call: Option<String>,
    },
    /// The engineer answered question `request`: the form's values, or `None` for a skip.
    Reply {
        request: usize,
        content: Option<serde_json::Map<String, Value>>,
    },
    /// The agent sent something the app could not read; the run goes on.
    Unreadable { problem: String },
    /// Tool call `tool_call` ran, as `call` says (its command, else its title), without the
    /// agent asking Postil first, and a gate of Postil's would have refused it here (a merge,
    /// a push, a GitHub write, a command that destroys work): the agent's own permission
    /// mode, or a rule of its own, let it through (`run/events.rs`, `unasked_warning`).
    Unasked { tool_call: String, call: String },
    /// Why a follow-up's earlier conversation could not be reopened: its prompt went to a new
    /// agent told the thread so far (`run/resume.rs`), not the words alone the header holds.
    SessionNotice { notice: String },
    /// The effort the agent's session runs at, as the agent reports it, and why it is not the
    /// one asked for when it is not. Logged before the prompt goes; not at all for an agent
    /// that reports none.
    Effort(EffortRan),
    /// The engineer asked the agent to stop.
    CancelRequested,
    /// The turn ended.
    Ended { reason: StopReason },
    /// The agent is not started in this repository ([`Error::AgentNotStarted`]), logged just
    /// before the run's [`Entry::Failed`]: a follow-up is refused too until the engineer fixes
    /// why, and the page's follow-up boxes say so.
    AgentNotStarted,
    /// The run failed: the agent did not start, refused the prompt, or exited.
    Failed { error: String },
    /// A proposing reviewer's findings, read from its reply when its turn ended
    /// (`review::findings_in`); `problem` says why none could be read.
    Findings {
        findings: Vec<Finding>,
        problem: Option<String>,
    },
    /// The author's report, read from the reply of a run that is not a review stage when its
    /// turn ended well (`report::read`), logged with the run's end.
    Report { report: Report },
    /// Where a [`Entry::Report`] would be: why no report could be read.
    NoReport { problem: String },
    /// A pipeline's author ended its turn well with no report (`problem` says why none was
    /// read), and Postil asked it once, in the same session, for the report
    /// ([`crate::report::ASK_MISSING`]): the run goes on with that turn (issue #229).
    ReportAsked { problem: String },
    /// Postil refused a tool call of the agent's (`refused` names it), and the agent ended its
    /// turn as cancelled at once, with no word after the refusal: Grok ends its whole turn on
    /// any rejected permission request (issue #295). Postil told it in the same session that
    /// the call was refused and will be again, and asked it to go on without it
    /// ([`GO_ON_LIMIT`] times at most in a run): the run goes on with that turn.
    GoOnAsked { refused: String },
    /// The title and the text of the pull request, which the agent of a pipeline's writable
    /// run wrote between marks in its reply (`written::PULL_REQUEST`), logged with the run's
    /// end when its turn ended well. `block` is the marks and what is between them as the
    /// reply holds them: the page leaves exactly this out of the reply it draws, as it does a
    /// report's block. A reply that holds none logs nothing.
    PullText {
        title: String,
        body: String,
        block: String,
    },
    /// An analysis run's turn ended well and nothing was stored: `problem` says why (its reply
    /// was empty, or did not read, or the file could not be written). Logged with the run's
    /// end, and becomes the run's problem. A run whose analysis was stored logs nothing: its
    /// diagrams name it.
    NoAnalysis { problem: String },
    /// The run changed files it may only read, and Postil put the worktree back: `text` says
    /// so, and becomes the run's problem. Logged before the run's end, for a run whose end
    /// logs no findings (a proposer's that ended well says it there).
    Undone { text: String },
    /// A snapshot of the working tree, a git tree id ([`Repo::snapshot`]), taken before the
    /// agent gets the prompt or as its turn ends.
    ///
    /// [`Repo::snapshot`]: crate::repo::Repo::snapshot
    Snapshot { point: Point, tree: String },
}

/// An entry as the log and the page hold it: the entry's own fields, then when it was recorded.
/// The entry comes first, so a log line still starts with its kind
/// ([`is_skippable_summary_line`]).
#[derive(Debug, Serialize)]
pub(crate) struct Stamped<E> {
    #[serde(flatten)]
    entry: E,
    /// Unix seconds. `None` for an entry of a log written before entries had times.
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<u64>,
}

/// The time of a log line, read apart from its entry: see [`Stamped`].
#[derive(Deserialize)]
struct EntryTime {
    at: Option<u64>,
}

/// When the entry of log line `line` was recorded, if it says.
fn time_of(line: &str) -> Option<u64> {
    serde_json::from_str::<EntryTime>(line).ok()?.at
}

/// When a snapshot was taken: before a run, or after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Point {
    Before,
    After,
}

/// What runs changed, as `GET /api/run/changes` gives it: the snapshots compared, and the
/// diff between them as the page reads it (`patch` and `tooLarge` beside them). `after` is
/// `None` when the files as they are now stood in for it.
#[derive(Debug, Serialize)]
pub(crate) struct Changes {
    pub(super) before: String,
    pub(super) after: Option<String>,
    #[serde(flatten)]
    pub(super) diff: crate::repo::PageDiff,
}

/// A file a tool call touches: relative to the repository root when it is inside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Place {
    path: String,
    line: Option<u32>,
}

/// What a tool call produced that the run panel shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Output {
    Text {
        text: String,
    },
    Diff {
        path: String,
        old_text: Option<String>,
        new_text: String,
    },
}

/// A step of the agent's plan, as the run panel shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Step {
    content: String,
    status: PlanEntryStatus,
}

/// An answer to a permission request, as the agent offered it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Choice {
    id: String,
    name: String,
    kind: PermissionKind,
}

/// Where a run is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Status {
    /// The agent is starting.
    Starting,
    Running,
    /// A permission request is open.
    Waiting,
    /// The engineer cancelled and the agent has not stopped yet.
    Cancelling,
    Ended,
    Failed,
    /// The log has no end and this process does not run it: the app crashed or was killed
    /// while it ran, or another window is running it.
    Unfinished,
}

/// A run as the page gets it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunView {
    id: String,
    agent: String,
    /// The notes sent and the prompt, left out of a view from a later entry than the first:
    /// they never change, and the prompt quotes every note with its code, often most of a
    /// reply the page asks for many times a second (ui/run-store.js keeps them).
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt: Option<String>,
    /// What the page calls the run ([`summary_title`]).
    title: Option<String>,
    started_at: u64,
    /// When the run ended ([`RunState::ended_at`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    ended_at: Option<u64>,
    status: Status,
    /// The effort in effect ([`Entry::Effort`]).
    #[serde(skip_serializing_if = "EffortRan::is_empty")]
    effort: EffortRan,
    /// The entries from the number the page asked for on.
    entries: Vec<Stamped<Entry>>,
    /// How many entries the run has; the page asks for the ones after it next time.
    total: usize,
    problem: Option<String>,
    /// Why the agent started without team memory, when the run says so (`memory.rs`,
    /// "Agents"). Apart from `problem`, which the page reads as the run's trouble.
    memory_notice: Option<String>,
    /// Why a follow-up's earlier conversation could not be reopened ([`RunState::session_notice`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    session_notice: Option<String>,
    /// Milliseconds until a second Stop ends the agent, 0 once it would, while this process
    /// is stopping the run; the page offers Force stop from then on, after a reload too.
    force_in: Option<u64>,
    /// For a reviewer's run, which run it reviews and its place in the chain.
    review: Option<Stage>,
    /// For a follow-up, the run it follows and the engineer's words.
    follow_up: Option<FollowUp>,
    /// Whether the run's thread only reads ([`Header::read_only`]): the page offers no Apply,
    /// pull request or review for it.
    read_only: bool,
    /// For an analysis run, what it was asked ([`Header::analysis`]).
    analysis: Option<AnalysisRun>,
    /// For a memory draft, the turn it drafts after ([`Header::remember`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    remember: Option<Remember>,
    /// For a memory draft that is over, the draft or why there is none ([`draft_of`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    draft: Option<DraftView>,
    /// Whether the run belongs to a Hub Planning Mode session (`Header::plan.is_some()`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    plan: bool,
}

/// How full a thread's agent session's context window is (`GET /api/run/contexts`): the
/// thread's first run, the run whose session it is, and its fill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ThreadContext {
    pub(crate) thread: String,
    pub(crate) run: String,
    pub(crate) used: u64,
    pub(crate) size: u64,
}

/// A session's context window: `used` tokens of `size`, as the agent reported them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct ContextFill {
    pub(crate) used: u64,
    pub(crate) size: u64,
}

/// Lightweight summary of one run for `GET /api/runs`'s `index` array, so the sidebar tree can
/// show every thread's follow-ups and peer-review status without fetching full run logs.
#[expect(
    clippy::struct_excessive_bools,
    reason = "flat JSON wire flags read directly by ui/work-tree-runs.js"
)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunIndexEntry {
    pub(crate) id: String,
    pub(crate) agent: String,
    /// First non-empty line of the prompt (or follow-up text), capped for display.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) title: Option<String>,
    pub(crate) notes: Vec<String>,
    pub(crate) started_at: u64,
    /// When the run ended ([`RunState::ended_at`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) ended_at: Option<u64>,
    pub(crate) status: Status,
    /// Stop reason of the last `Ended` entry, when the run ended.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) end_reason: Option<StopReason>,
    /// For a reviewer's run, which run it reviews and its place in the chain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) review: Option<Stage>,
    /// For a follow-up, the id of the run it follows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) follow_up_of: Option<String>,
    pub(crate) read_only: bool,
    pub(crate) analysis: bool,
    pub(crate) remember: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) plan: bool,
    /// Findings logged by this run (non-zero for proposing review stages).
    pub(crate) findings_count: usize,
    /// True when this review stage stopped the review chain before the judge.
    pub(crate) review_stopped: bool,
    /// True when a findings entry recorded a parse problem.
    pub(crate) has_problems: bool,
    /// True when a live run has an unanswered permission request or question.
    pub(crate) needs_attention: bool,
    /// Why the run log could not be read, or its terminal problem.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) problem: Option<String>,
}

impl Run {
    /// Creates the log for a new run in `dir`, with the next free id, takes the lock of the
    /// run's thread, `thread`, and writes the header, which `opening` gives. `runs/active.lock`
    /// is held only for this: it makes taking a number, counting the live runs and taking a
    /// thread's lock one step across windows, so no two windows both see a place under
    /// [`MAX_LIVE`].
    ///
    /// `opening` is called with the run's id once the run has its place, under
    /// `runs/active.lock`, before the log exists: an ask saves its note there, sent in this run,
    /// so an ask refused at the cap saves nothing, and every log on disk names notes saved
    /// before it (`Runner::delete_runs_without_notes`).
    ///
    /// # Errors
    ///
    /// [`Error::RunElsewhere`] when another window's run works in the thread, or another
    /// window holds a lock this takes past [`LOCK_PATIENCE`]; [`Error::TooManyRuns`] when
    /// [`MAX_LIVE`] runs are live in the repository; [`Error::BadRequest`] for a thread id
    /// that is not a run's; [`Error::ReadRun`] when the thread locks cannot be listed or
    /// opened; the error of `opening`; and [`Error::WriteRun`] when a file cannot be written.
    pub(super) fn create<'a>(
        dir: &Path,
        thread: InThread<'_>,
        usage: Option<LedgerSink>,
        opening: impl FnOnce(&str) -> Result<Opening<'a>>,
    ) -> Result<Self> {
        let active_path = dir.join("active.lock");
        let mut active = hold_run_lock(dir)?;
        let own = match thread {
            InThread::Open(id) => Some(id),
            InThread::New => None,
        };
        let lock = own.map(|id| hold_thread_lock(dir, id)).transpose()?;

        // A lock released a moment ago can still look held ([`take_lock`]): a count at the cap
        // is taken again until it is under it, for up to [`LOCK_PATIENCE`] in all, which only
        // a send about to be refused waits.
        let deadline = Instant::now() + LOCK_PATIENCE;
        let live = loop {
            let live = live_threads(dir, own)?;
            if live.len() < MAX_LIVE || Instant::now() >= deadline {
                break live;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        if live.len() >= MAX_LIVE {
            return Err(Error::TooManyRuns { live });
        }

        // A deleted run's number is not given again (`last_run`): a page that read the old R5
        // would show a new R5 as the old one. Every window takes a number under
        // `runs/active.lock`, held here, and the highest log on disk counts, so the number is
        // free until the file below claims it.
        let used = last_run(&mut active).map_err(cannot_write(&active_path))?;
        // Checked: the file can say anything, and wrapping to R0 would give a used number.
        let number = highest_run(dir)
            .map_err(cannot_write(dir))?
            .max(used)
            .checked_add(1)
            .ok_or_else(|| {
                cannot_write(&active_path)(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "no run number is left after the highest given",
                ))
            })?;
        let id = format!("R{number}");
        let Opening {
            agent,
            effort,
            notes,
            prompt,
            origin,
            read_only,
        } = opening(&id)?;

        // `create_new` all the same: a file something other than Postil made meanwhile is
        // refused, never written over.
        let file = log_file(dir, &id);
        let mut log = File::options()
            .append(true)
            .create_new(true)
            .open(&file)
            .map_err(cannot_write(&file))?;
        let mut header = Header {
            version: LOG_VERSION,
            id,
            agent: agent.to_owned(),
            effort,
            notes,
            prompt,
            started_at: now_secs(),
            review: None,
            follow_up: None,
            read_only,
            analysis: None,
            remember: None,
            plan: None,
        };
        match origin {
            Origin::Notes => {}
            Origin::Review(stage) => header.review = Some(stage),
            Origin::FollowUp(followed) => header.follow_up = Some(followed),
            Origin::Analysis(asked) => header.analysis = Some(asked),
            Origin::Remember(drafted) => header.remember = Some(drafted),
            Origin::Plan(plan_id) => header.plan = Some(plan_id),
        }

        if let Err(source) = log.write_all(&json_line(&header)) {
            // A log without its header would be skipped as unreadable on every restart.
            drop(fs::remove_file(&file));

            return Err(Error::WriteRun { path: file, source });
        }

        if let Err(source) = record_last_run(&mut active, number) {
            drop(fs::remove_file(&file));

            return Err(Error::WriteRun {
                path: active_path,
                source,
            });
        }

        // A new thread's id is its first run's, unused until now, so its lock is free.
        let lock = match lock {
            Some(lock) => lock,
            None => hold_thread_lock(dir, &header.id).inspect_err(|_| {
                drop(fs::remove_file(&file));
            })?,
        };

        Ok(Self {
            file,
            usage,
            state: Mutex::new(RunState::new(header, Some(log), Some(lock))),
            git_done: Condvar::new(),
        })
    }

    /// The newest readable run log of notes in `dir`, read as a run this process does not run;
    /// `None` when there is none. An analysis run and a memory draft are passed over: the Run
    /// tab lists runs of notes. A newer log that cannot be read is skipped, and the run shown
    /// says why.
    pub(super) fn latest(dir: &Path) -> Result<Option<Self>> {
        let mut numbers = run_numbers(dir).map_err(cannot_read(dir))?;
        numbers.sort_unstable_by(|a, b| b.cmp(a));

        let mut skipped = None;
        for number in numbers {
            let file = log_file(dir, &format!("R{number}"));
            // Empty: another window created it a moment ago and is writing its header.
            if fs::metadata(&file).is_ok_and(|meta| meta.len() == 0) {
                continue;
            }
            match Self::read_if(&file, Header::listed) {
                Ok(Some(run)) => {
                    // Said whatever the run says of its own log: the engineer would not know
                    // otherwise that a newer run is not shown.
                    if let Some(skipped) = skipped {
                        let mut state = run.state();
                        state.problem = Some(match state.problem.take() {
                            Some(own) => format!("{own}; {skipped}"),
                            None => skipped,
                        });
                    }

                    return Ok(Some(run));
                }
                Ok(None) => {}
                Err(problem) => {
                    skipped.get_or_insert(format!(
                        "{} is not shown: {problem} (move it aside to hide this)",
                        file.display()
                    ));
                }
            }
        }

        Ok(None)
    }

    /// Reads a run log. Its lines are decoded lossily, so a character torn by a crash spoils
    /// one line, not the log. The error says why the header cannot be read.
    pub(super) fn read(file: &Path) -> std::result::Result<Self, String> {
        Self::read_if(file, |_| true).map(|run| run.expect("predicate always returns true"))
    }

    /// Reads a run log in a single pass when `keep(&header)` is true, or returns `Ok(None)`
    /// after reading only line 1 when false so skipped analysis/remember logs are not loaded
    /// whole into memory.
    fn read_if(
        file: &Path,
        keep: impl FnOnce(&Header) -> bool,
    ) -> std::result::Result<Option<Self>, String> {
        let (header, reader) = open_log(file)?;
        if !keep(&header) {
            return Ok(None);
        }

        // Line by line: a long run's log is megabytes, and its entries are held anyway.
        let mut state = RunState::new(header, None, None);
        for (index, line) in reader.split(b'\n').enumerate() {
            let line = line.map_err(|error| format!("it cannot be read ({error})"))?;
            if line.is_empty() {
                continue;
            }

            let line = String::from_utf8_lossy(&line);
            match serde_json::from_str::<Entry>(&line) {
                Ok(entry) => {
                    state.record(entry, time_of(&line));
                }
                // A torn last line, or a newer build's entry kind: the rest of the run is still
                // worth showing. A line another window is writing reads as torn until it ends,
                // which its next read shows.
                Err(error) => {
                    state.problem.get_or_insert_with(|| {
                        format!(
                            "line {} of {} is unreadable: {error}",
                            index + 2,
                            file.display()
                        )
                    });
                }
            }
        }

        Ok(Some(Self {
            file: file.to_owned(),
            usage: None,
            state: Mutex::new(state),
            git_done: Condvar::new(),
        }))
    }

    pub(super) fn state(&self) -> MutexGuard<'_, RunState> {
        lock(&self.state)
    }

    /// The run's state once `busy` no longer holds of it: waits for the git work in its
    /// worktree that another caller does ([`RunState::after_busy`], [`RunState::undo_busy`]),
    /// which that caller ends with [`Run::git_ended`].
    pub(super) fn wait_while(&self, busy: impl Fn(&RunState) -> bool) -> MutexGuard<'_, RunState> {
        let mut state = self.state();
        while busy(&state) {
            state = self
                .git_done
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
        state
    }

    /// Ends git work others may wait for: `end` clears its flag, and every waiter looks again.
    pub(super) fn git_ended(&self, end: impl FnOnce(&mut RunState)) {
        end(&mut self.state());
        self.git_done.notify_all();
    }

    /// Records the underlying model id reported by the agent's session, when known.
    pub(super) fn set_model(&self, model: Option<&str>) {
        if let Some(model) = model {
            self.state().model = Some(model.to_owned());
        }
    }

    /// Records the cumulative session cost already accounted for by earlier turns on a kept
    /// agent, so this run logs only its incremental cost.
    pub(super) fn set_cost_baseline(&self, baseline: Option<UsageCost>) {
        self.state().usage.cost_baseline = baseline;
    }

    /// How full its session's context window was at the end of the run before, for a run
    /// that goes on in the same session: shown until the agent reports again.
    pub(super) fn set_context_baseline(&self, fill: Option<ContextFill>) {
        self.state().usage.context_baseline = fill;
    }

    /// How full its session's context window is, as last reported (`GET /api/run/contexts`).
    pub(super) fn context(&self) -> Option<ContextFill> {
        self.state().usage.context()
    }

    /// The latest cumulative session cost reported on this run (or its baseline if none).
    pub(super) fn session_cost(&self) -> Option<UsageCost> {
        self.state().usage.session_cost()
    }

    /// Claims the run's end for the caller: true when the run is live and no one claimed it
    /// before, under one hold of the state ([`RunState::end_claimed`]).
    pub(super) fn claim_end(&self) -> bool {
        let mut state = self.state();
        let claimed = state.live() && !state.end_claimed;
        state.end_claimed |= claimed;

        claimed
    }

    /// Adds an entry to the run and its log. A run that ended takes no more entries.
    pub(super) fn record(&self, entry: Entry) {
        let finished = {
            let mut state = self.state();
            if !state.live() {
                return;
            }

            let outcome = self.write(&mut state, entry);
            outcome.and_then(|outcome| self.usage_record(&state, outcome))
        };
        self.write_usage(finished);
    }

    /// Asks this run's author, whose turn ended well with no report (`problem`), for it in a
    /// turn of its own (`ask`, true once the prompt is sent), and logs that it was asked
    /// ([`Entry::ReportAsked`]), keeping what the turn that ended used (`tokens`, `cost`) for
    /// the run's total. Under one hold of the state, so a run that ended, or that the engineer
    /// asked to stop, meanwhile is asked nothing. False, with nothing logged, then or when `ask`
    /// failed.
    pub(super) fn record_report_asked(
        &self,
        problem: String,
        tokens: Option<PromptUsage>,
        cost: Option<UsageCost>,
        ask: impl FnOnce() -> bool,
    ) -> bool {
        let mut state = self.state();
        // A Stop that came after the reply was read, before this hold, is seen here.
        if !state.may_ask_for_report() || !ask() {
            return false;
        }

        state.usage.record_turn(tokens, cost);
        self.write(&mut state, Entry::ReportAsked { problem });

        true
    }

    /// Asks this run's agent, whose turn just ended on a refusal of Postil's
    /// ([`RunState::stopped_on_refusal`]), to go on without the refused call, in a turn of its
    /// own (`ask` is given what was refused, and is true once the prompt is sent), and logs it
    /// ([`Entry::GoOnAsked`]), keeping what the turn that ended used (`tokens`, `cost`) for the
    /// run's total. Under one hold of the state, so a run that ended, or that the engineer asked
    /// to stop, meanwhile is asked nothing. False, with nothing logged, then or when `ask`
    /// failed.
    pub(super) fn record_go_on_asked(
        &self,
        tokens: Option<PromptUsage>,
        cost: Option<UsageCost>,
        ask: impl FnOnce(&str) -> bool,
    ) -> bool {
        let mut state = self.state();
        let Some(refused) = state.stopped_on_refusal() else {
            return false;
        };
        if !ask(&refused) {
            return false;
        }

        state.usage.record_turn(tokens, cost);
        self.write(&mut state, Entry::GoOnAsked { refused });

        true
    }

    /// Records the snapshot at `point` unless the run has one there, checked under the same
    /// hold of the state: a forced stop and the agent's last event may both end a run.
    pub(super) fn record_snapshot(&self, point: Point, tree: String) {
        let mut state = self.state();
        if state.live() && state.snapshot(point).is_none() {
            self.write(&mut state, Entry::Snapshot { point, tree });
        }
    }

    /// Appends `entry` to the log and to `state`, which the caller holds. Returns how the run
    /// ended when `entry` ended it.
    fn write(&self, state: &mut RunState, entry: Entry) -> Option<RunOutcome> {
        let flush = !matches!(entry, Entry::Message { .. } | Entry::Thought { .. });
        let at = Some(now_secs());
        if let Some(log) = &mut state.log {
            state.write_buf.clear();
            serde_json::to_writer(&mut state.write_buf, &Stamped { entry: &entry, at })
                .expect("run log entries are plain JSON values");
            state.write_buf.push(b'\n');
            let result = log
                .write_all(&state.write_buf)
                .and_then(|()| if flush { log.flush() } else { Ok(()) });

            if state.write_buf.capacity() > 64 * 1024 {
                state.write_buf.shrink_to(64 * 1024);
            }

            if let Err(error) = result {
                // What its buffer still holds is dropped, not written as it closes: after a
                // line torn here, nothing more is.
                if let Some(log) = state.log.take() {
                    drop(log.into_parts());
                }
                state.problem.get_or_insert(format!(
                    "the run log {} could not be written, so this run will not be shown whole after \
                     a restart: {error}",
                    self.file.display()
                ));
            }
        }

        state.record(entry, at)
    }

    /// Records an agent's event, and returns the notes to mark sent now: the first sign that
    /// the agent took the turn (an update, a permission request, or a stop other than a
    /// refusal) releases them. A turn that fails or is refused at once leaves them open.
    /// `answer`, the event's auto-answer, is recorded with it, at once; `report`, the author's
    /// report of a turn that ended well, just before it.
    pub(super) fn record_event(
        &self,
        event: Event,
        report: Vec<Entry>,
        answer: Option<Entry>,
        root: &Path,
    ) -> Option<Vec<String>> {
        // One hold of the state for the event, its report, its answer and the notes: a reader
        // sees all the entries or none, and a run that ended meanwhile (a forced stop, a close)
        // takes none of them, nor marks its notes sent. Taken first, since an update is read by
        // the kind of its call.
        let (notes, finished) = {
            let mut state = self.state();
            if !state.live() {
                return None;
            }

            state.heard_at = Instant::now();
            let entry = match event {
                Event::Update(SessionUpdate::UsageUpdate { used, size, cost }) => {
                    state.usage.record_update(used, size, cost);
                    return None;
                }
                Event::Update(update) => {
                    let entry = entry_of(update, root, &state.kinds)?;
                    state.without_repeated_output(entry)
                }
                Event::Permission(request) => Entry::Permission {
                    request: request.number,
                    tool_call: request.tool_call.tool_call_id,
                    title: request.tool_call.title,
                    options: request
                        .options
                        .into_iter()
                        .map(|option| Choice {
                            id: option.option_id,
                            name: option.name,
                            kind: option.kind,
                        })
                        .collect(),
                },
                Event::Question(question) => Entry::Question {
                    request: question.number,
                    message: question.message,
                    fields: question.schema,
                    tool_call: question.tool_call,
                },
                Event::Withdrawn { number } => Entry::Answer {
                    request: number,
                    option: None,
                },
                Event::TurnEnded(TurnEnd::Stopped {
                    reason,
                    usage,
                    cost,
                }) => {
                    state.usage.record_turn(usage, cost);
                    // A turn Postil or the engineer asked to stop was stopped, whatever its
                    // agent answers: one that ends it as done after the cancel would read as
                    // Done, as a stage stopped for an unanswered question did (issue #380).
                    let reason = if reason == StopReason::EndTurn && state.cancel_requested {
                        StopReason::Cancelled
                    } else {
                        reason
                    };
                    Entry::Ended { reason }
                }
                Event::TurnEnded(TurnEnd::Failed(error)) => Entry::Failed { error },
                Event::Unreadable(problem) => Entry::Unreadable { problem },
                Event::Exited { stderr } => Entry::Failed {
                    error: Error::AgentExited { stderr }.to_string(),
                },
            };
            // A refusal is the model declining the work: its notes stay open, as for an error.
            let took_turn = !matches!(
                entry,
                Entry::Failed { .. }
                    | Entry::Unreadable { .. }
                    | Entry::Ended {
                        reason: StopReason::Refusal
                    }
            );

            let mut outcome = None;
            for entry in report.into_iter().chain([entry]).chain(answer) {
                // Every entry is written; only the first one that ends the run sets the outcome.
                let ended = self.write(&mut state, entry);
                outcome = outcome.or(ended);
            }

            let finished = outcome.and_then(|outcome| self.usage_record(&state, outcome));
            let notes = if took_turn {
                state.unmarked.take()
            } else {
                None
            };
            (notes, finished)
        };
        self.write_usage(finished);
        notes
    }

    fn usage_record(&self, state: &RunState, outcome: RunOutcome) -> Option<LedgerRecord> {
        let sink = self.usage.as_ref()?;
        let origin = if state.header.review.is_some() {
            RunOrigin::Review
        } else if state.header.follow_up.is_some() {
            RunOrigin::FollowUp
        } else if state.header.analysis.is_some() {
            RunOrigin::Analysis
        } else if state.header.remember.is_some() {
            RunOrigin::Remember
        } else if state.header.plan.is_some() {
            RunOrigin::Plan
        } else {
            RunOrigin::Notes
        };
        Some(LedgerRecord {
            version: RECORD_VERSION,
            run_id: state.header.id.clone(),
            repo: sink.repo.clone(),
            agent: state.header.agent.clone(),
            model: state.model.clone(),
            origin,
            outcome,
            started_at: state.header.started_at,
            ended_at: state
                .ended_at
                .unwrap_or_else(|| now_secs().max(state.header.started_at)),
            tokens: state.usage.tokens.unwrap_or_default(),
            context_used: state.usage.context_used,
            context_size: state.usage.context_size,
            cost: state.usage.turn_cost(),
            tool_calls: state.kinds.len() as u64,
            secondary_model: false,
            whole_process: false,
        })
    }

    /// Appends the finished run's usage record to the ledger. A failure does not fail the
    /// run, which has ended, but becomes the run's problem, so the engineer learns why the
    /// Usage report is missing it.
    fn write_usage(&self, record: Option<LedgerRecord>) {
        let (Some(sink), Some(record)) = (&self.usage, record) else {
            return;
        };
        if let Err(error) = ledger::append(&sink.file, &record) {
            self.state().problem.get_or_insert(format!(
                "this run's usage was not recorded in {}: {error}",
                sink.file.display()
            ));
        }
    }

    /// The run as the page gets it, with the entries from number `after` on, and the notes
    /// and the prompt only when `after` is 0.
    pub(super) fn view(&self, after: usize) -> RunView {
        let state = self.state();
        let whole = after == 0;
        RunView {
            id: state.header.id.clone(),
            agent: state.header.agent.clone(),
            notes: whole.then(|| state.header.notes.clone()),
            prompt: whole.then(|| state.header.prompt.clone()),
            title: summary_title(&state.header),
            started_at: state.header.started_at,
            ended_at: state.ended_at,
            status: state.status(),
            effort: state.effort.clone(),
            entries: state.stamped_from(after),
            total: state.entries.len(),
            problem: state.problem.clone(),
            memory_notice: state.memory_notice.clone(),
            session_notice: state.session_notice.clone(),
            force_in: state.cancel_asked.filter(|_| state.live()).map(|at| {
                u64::try_from(FORCE_AFTER.saturating_sub(at.elapsed()).as_millis())
                    .expect("at most FORCE_AFTER, 3 s")
            }),
            review: state.header.review.clone(),
            follow_up: state.header.follow_up.clone(),
            read_only: state.header.read_only,
            analysis: state.header.analysis.clone(),
            remember: state.header.remember.clone(),
            draft: draft_of(&state),
            plan: state.header.plan.is_some(),
        }
    }

    /// Lightweight summary of this run for `GET /api/runs`'s `index`.
    pub(super) fn summary(&self) -> RunIndexEntry {
        let state = self.state();
        summary_from_state(&state)
    }
}

/// The first line of `text` that is not blank, trimmed and cut to 160 characters.
fn first_line(text: &str) -> Option<String> {
    let line = text.lines().find_map(non_blank)?;
    Some(line.chars().take(160).collect())
}

/// `text` trimmed, unless it is blank.
fn non_blank(text: &str) -> Option<&str> {
    Some(text.trim()).filter(|text| !text.is_empty())
}

/// Title of a run from its header: the follow-up's words, else the first note's, else the
/// prompt's first line. A prompt of notes opens with words of Postil's own, the same in each.
fn summary_title(header: &Header) -> Option<String> {
    if let Some(follow) = &header.follow_up {
        return first_line(&follow.text);
    }
    header
        .notes
        .first()
        .and_then(|id| notes::words_in(&header.prompt, id))
        .and_then(first_line)
        .or_else(|| first_line(&header.prompt))
}

/// Accumulates lightweight summary fields from run entries for both in-memory and on-disk reads.
#[derive(Default)]
struct SummaryAcc {
    end_reason: Option<StopReason>,
    findings_count: usize,
    review_stopped: bool,
    has_problems: bool,
}

impl SummaryAcc {
    fn observe(&mut self, entry: &Entry) {
        match entry {
            Entry::Ended { reason } => {
                self.end_reason = Some(*reason);
                if *reason != StopReason::EndTurn {
                    self.review_stopped = true;
                }
            }
            Entry::Findings { findings, problem } => {
                self.findings_count += findings.len();
                if let Some(problem) = problem {
                    self.has_problems = true;
                    if problem.contains("stops here") {
                        self.review_stopped = true;
                    }
                }
            }
            _ => {}
        }
    }

    fn into_entry(
        self,
        header: Header,
        ended_at: Option<u64>,
        status: Status,
        problem: Option<String>,
    ) -> RunIndexEntry {
        RunIndexEntry {
            title: summary_title(&header),
            id: header.id,
            agent: header.agent,
            notes: header.notes,
            started_at: header.started_at,
            ended_at,
            status,
            end_reason: self.end_reason,
            review: header.review,
            follow_up_of: header.follow_up.map(|f| f.of),
            read_only: header.read_only,
            analysis: header.analysis.is_some(),
            remember: header.remember.is_some(),
            plan: header.plan.is_some(),
            findings_count: self.findings_count,
            review_stopped: self.review_stopped,
            has_problems: self.has_problems,
            needs_attention: status == Status::Waiting,
            problem,
        }
    }
}

/// Builds a [`RunIndexEntry`] from an in-memory [`RunState`].
fn summary_from_state(state: &RunState) -> RunIndexEntry {
    let mut acc = SummaryAcc::default();
    for entry in &state.entries {
        acc.observe(entry);
    }
    acc.into_entry(
        state.header.clone(),
        state.ended_at,
        state.status(),
        state.problem.clone(),
    )
}

/// Prefix check for bulky streaming entry kinds that do not affect a disk run's summary.
fn is_skippable_summary_line(line: &[u8]) -> bool {
    const SKIPPED: [&[u8]; 6] = [
        b"{\"kind\":\"message\"",
        b"{\"kind\":\"thought\"",
        b"{\"kind\":\"tool\"",
        b"{\"kind\":\"toolUpdate\"",
        b"{\"kind\":\"plan\"",
        b"{\"kind\":\"snapshot\"",
    ];
    SKIPPED.iter().any(|kind| line.starts_with(kind))
}

/// Reads a lightweight [`RunIndexEntry`] from a run log on disk without retaining all entries.
pub(super) fn read_summary(file: &Path) -> std::result::Result<RunIndexEntry, String> {
    let (header, mut reader) = open_log(file)?;
    let mut state = RunState::new(header, None, None);
    let mut acc = SummaryAcc::default();
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = reader
            .read_until(b'\n', &mut line)
            .map_err(|error| format!("it cannot be read ({error})"))?;
        if read == 0 {
            break;
        }

        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }

        if line.is_empty() || is_skippable_summary_line(&line) {
            continue;
        }

        let line = String::from_utf8_lossy(&line);
        let Ok(entry) = serde_json::from_str::<Entry>(&line) else {
            continue;
        };
        acc.observe(&entry);
        state.apply(&entry, time_of(&line));
    }

    let status = state.status();

    Ok(acc.into_entry(state.header, state.ended_at, status, state.problem))
}

/// Fallback summary when a run log file exists on disk but its header cannot be parsed.
pub(super) fn unreadable_summary(id: String, problem: String) -> RunIndexEntry {
    RunIndexEntry {
        id,
        agent: String::new(),
        title: None,
        notes: Vec::new(),
        started_at: 0,
        ended_at: None,
        status: Status::Unfinished,
        end_reason: None,
        review: None,
        follow_up_of: None,
        read_only: false,
        analysis: false,
        remember: false,
        plan: false,
        findings_count: 0,
        review_stopped: false,
        has_problems: false,
        needs_attention: false,
        problem: Some(problem),
    }
}

/// The draft of a memory draft run that is over ([`DraftView`]); `None` for any other run, and
/// for one still under way. A draft whose agent changed files is refused whatever its reply
/// says: what it read is not the thread's tree. Reads the reply from its end once.
fn draft_of(state: &RunState) -> Option<DraftView> {
    state.header.remember.as_ref()?;
    if state.live() {
        return None;
    }

    let failed = |problem: String| Some(DraftView::Failed { problem });
    let undone = state.entries.iter().find_map(|entry| match entry {
        Entry::Undone { text } => Some(text.clone()),
        _ => None,
    });
    if let Some(text) = undone {
        return failed(text);
    }

    let end = state.last(|entry| match entry {
        Entry::Ended { reason } => Some(Ok(*reason)),
        Entry::Failed { error } => Some(Err(error.clone())),
        _ => None,
    });
    match end {
        Some(Ok(StopReason::EndTurn)) => {}
        Some(Ok(StopReason::Cancelled)) => {
            return failed("the draft was stopped before the agent finished it".to_owned());
        }
        Some(Ok(_)) => return failed("the agent's turn ended before it finished".to_owned()),
        Some(Err(error)) => return failed(format!("the draft run failed: {error}")),
        None => return failed("the draft run did not finish".to_owned()),
    }

    match crate::review::last_json_block::<DraftBlock>(&state.reply()) {
        Ok(DraftBlock { summary, body })
            if !summary.trim().is_empty() && !body.trim().is_empty() =>
        {
            Some(DraftView::Ready { summary, body })
        }
        Ok(_) => failed("the agent's draft has a blank summary or body".to_owned()),
        Err(problem) => {
            if let Some(denied) = state
                .last_denied_permission()
                .filter(|d| d.after_last_message)
            {
                failed(format!(
                    "the agent ended without drafting a memory after {}",
                    denied.describe(true)
                ))
            } else {
                failed(format!("the agent's reply holds no draft: {problem}"))
            }
        }
    }
}

// Debug output names the run and its state, never its prompt or entries: they quote note
// bodies and code, which `notes.rs` keeps out of Debug output too.
impl fmt::Debug for Run {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = self.state();
        f.debug_struct("Run")
            .field("id", &state.header.id)
            .field("entries", &state.entries.len())
            .field("status", &state.status())
            .finish_non_exhaustive()
    }
}

impl RunState {
    fn new(header: Header, log: Option<File>, lock: Option<File>) -> Self {
        Self {
            header,
            entries: Vec::new(),
            times: Vec::new(),
            ended_at: None,
            log: log.map(std::io::BufWriter::new),
            write_buf: Vec::new(),
            lock,
            started: false,
            cancel_requested: false,
            cancel_asked: None,
            heard_at: Instant::now(),
            answered_by_engineer: HashSet::new(),
            after_claimed: false,
            after_busy: false,
            undo_busy: false,
            end_claimed: false,
            thread_ending: false,
            unmarked: None,
            model: None,
            effort: EffortRan::default(),
            usage: RunUsage::default(),
            end: None,
            requested: BTreeSet::new(),
            answered: BTreeSet::new(),
            kinds: HashMap::new(),
            calls: HashMap::new(),
            outputs: HashMap::new(),
            problem: None,
            memory_notice: None,
            session_notice: None,
        }
    }

    /// Follows the tool calls `event` reports, and returns the one it ends, as completed, when
    /// the agent never asked permission for it: the call's id and what was seen of it, once
    /// per call. A request comes before its call runs, so a call that completed unasked was
    /// let through by the agent itself.
    pub(super) fn watch_call(&mut self, event: &Event) -> Option<(String, SeenCall)> {
        let (id, kind, title, input, status) = match event {
            Event::Permission(request) => {
                let id = request.tool_call.tool_call_id.clone();
                self.calls.entry(id).or_default().asked = true;

                return None;
            }
            Event::Update(SessionUpdate::ToolCall(call)) => (
                &call.tool_call_id,
                Some(call.kind),
                Some(&call.title),
                call.raw_input.as_ref(),
                Some(call.status),
            ),
            Event::Update(SessionUpdate::ToolCallUpdate(update)) => (
                &update.tool_call_id,
                update.kind,
                update.title.as_ref(),
                update.raw_input.as_ref(),
                update.status,
            ),
            _ => return None,
        };
        let seen = self.calls.entry(id.clone()).or_default();
        if kind.is_some() {
            seen.kind = kind;
        }

        if let Some(title) = title {
            seen.title = Some(title.clone());
        }

        if let Some(command) = input.and_then(storage::command_of) {
            seen.command = Some(command);
        }

        if status != Some(ToolCallStatus::Completed) || seen.asked || seen.told {
            return None;
        }

        seen.told = true;

        Some((id.clone(), seen.clone()))
    }

    /// Last reported [`ToolKind`] for `call_id`, if any.
    pub(super) fn kind_of(&self, call_id: &str) -> Option<ToolKind> {
        self.kinds.get(call_id).copied()
    }

    /// `entry` with a tool update's output left out when it repeats what the call last
    /// showed, or when the call, not yet done, has recorded [`MAX_CALL_OUTPUT`] already: an
    /// update without one leaves the call's as it is, here and on the page. Agents may send a
    /// call's whole output with every update, and kept, an execute call that streams would
    /// hold each copy in memory, in the log and in the page's view: each up to
    /// [`MAX_OUTPUT`], and different each time while its output grows. The update that ends
    /// the call keeps its output, or, with none, is given the newest one left out, so the call
    /// ends showing its last output as far as the log keeps it.
    fn without_repeated_output(&mut self, mut entry: Entry) -> Entry {
        let digest = |output: &[Output]| {
            use std::hash::{Hash as _, Hasher as _};

            let mut hasher = std::hash::DefaultHasher::new();
            output.hash(&mut hasher);

            hasher.finish()
        };

        let size = |output: &[Output]| -> usize {
            output
                .iter()
                .map(|output| match output {
                    Output::Text { text } => text.len(),
                    Output::Diff {
                        path,
                        old_text,
                        new_text,
                    } => path.len() + old_text.as_ref().map_or(0, String::len) + new_text.len(),
                })
                .sum()
        };
        match &mut entry {
            Entry::Tool { id, output, .. } => {
                // Sent again for a call already shown: its output counts toward the same bound.
                let before = self.outputs.get(id).map_or(0, |recorded| recorded.bytes);
                let recorded = Recorded {
                    digest: Some(digest(output)),
                    bytes: before.saturating_add(size(output)),
                    held: None,
                };
                self.outputs.insert(id.clone(), recorded);
            }
            Entry::ToolUpdate {
                id,
                output: output @ Some(_),
                status,
                ..
            } => {
                let shown = output.as_deref().unwrap_or_default();
                let new = digest(shown);
                let ends = matches!(
                    status,
                    Some(ToolCallStatus::Completed | ToolCallStatus::Failed)
                );

                let recorded = self.outputs.entry(id.clone()).or_default();
                if recorded.digest == Some(new) {
                    *output = None;
                    recorded.held = None;
                } else if !ends && recorded.bytes >= MAX_CALL_OUTPUT {
                    recorded.held = output.take();
                } else {
                    recorded.digest = Some(new);
                    recorded.bytes = recorded.bytes.saturating_add(size(shown));
                    recorded.held = None;
                }
            }
            Entry::ToolUpdate {
                id,
                output: output @ None,
                status: Some(ToolCallStatus::Completed | ToolCallStatus::Failed),
                ..
            } => {
                if let Some(held) = self.outputs.get_mut(id).and_then(|r| r.held.take()) {
                    *output = Some(held);
                }
            }
            _ => {}
        }

        entry
    }

    /// The first `Some` that `pick` gives, asked from the latest entry back.
    fn last<'a, T>(&'a self, pick: impl FnMut(&'a Entry) -> Option<T>) -> Option<T> {
        self.entries.iter().rev().find_map(pick)
    }

    /// The author's report, when the run logged one.
    fn report(&self) -> Option<Report> {
        self.last(|entry| match entry {
            Entry::Report { report } => Some(report.clone()),
            _ => None,
        })
    }

    /// The pull request's block in the reply, as logged with the run's end.
    fn pull_block(&self) -> Option<&str> {
        self.last(|entry| match entry {
            Entry::PullText { block, .. } => Some(block.as_str()),
            _ => None,
        })
    }

    /// Whether the engineer asked the run to stop, or this process its agent.
    fn asked_to_stop(&self) -> bool {
        self.cancel_requested || self.cancel_asked.is_some()
    }

    /// Why the run did not end well, in its own words: what Postil put back after a read-only
    /// run edited files, or else the error it failed with. `None` for one that ended well or
    /// was stopped.
    pub(super) fn failure(&self) -> Option<String> {
        let undone = self.last(|entry| match entry {
            Entry::Undone { text } => Some(text.clone()),
            _ => None,
        });

        undone.or_else(|| {
            self.last(|entry| match entry {
                Entry::Failed { error } => Some(error.clone()),
                _ => None,
            })
        })
    }

    /// Whether the author of this live run may still be asked for the report its turn ended
    /// without: it was not asked once already ([`Entry::ReportAsked`]), and the engineer did not
    /// ask it to stop.
    pub(super) fn may_ask_for_report(&self) -> bool {
        self.live()
            && !self.asked_to_stop()
            && !self
                .entries
                .iter()
                .any(|entry| matches!(entry, Entry::ReportAsked { .. }))
    }

    /// What Postil refused in this live run's turn, when the turn ended because of it (as
    /// cancelled, or as `end_turn`): the last request of the turn that was answered was
    /// answered with a rejecting option, and the agent said nothing after it. `None` when the
    /// engineer asked the run to stop, when its agent was asked to go on [`GO_ON_LIMIT`] times
    /// already, or when the turn holds no such refusal. Named by the request's title, as it is
    /// shown ([`sanitize_denied_label`]), else as "a tool call".
    pub(super) fn stopped_on_refusal(&self) -> Option<String> {
        // A request still left to the engineer as the turn ends is closed with it, and its
        // timer (`Runner::request_opened`) ended: a turn that went on would leave it waiting.
        if !self.live() || self.asked_to_stop() || self.open_request().is_some() {
            return None;
        }

        let asked = self
            .entries
            .iter()
            .filter(|entry| matches!(entry, Entry::GoOnAsked { .. }))
            .count();
        if asked >= GO_ON_LIMIT {
            return None;
        }

        // The turn: what came after the last prompt Postil sent in this run.
        let start = self
            .entries
            .iter()
            .rposition(|entry| matches!(entry, Entry::ReportAsked { .. } | Entry::GoOnAsked { .. }))
            .map_or(0, |at| at + 1);
        let turn = &self.entries[start..];
        let (at, request, chosen) =
            turn.iter()
                .enumerate()
                .rev()
                .find_map(|(at, entry)| match entry {
                    Entry::Answer {
                        request,
                        option: Some(chosen),
                    } => Some((at, *request, chosen)),
                    _ => None,
                })?;
        // The engineer's own rejection is no rule of Postil's, and it may be followed by a
        // word of theirs: the agent is not told otherwise.
        if self.answered_by_engineer.contains(&request) {
            return None;
        }

        let (call, title) = turn.iter().find_map(|entry| match entry {
            Entry::Permission {
                request: asked,
                tool_call,
                title,
                options,
            } if *asked == request => {
                rejects(options, chosen).then_some((tool_call.as_str(), title.as_deref()))
            }
            _ => None,
        })?;
        // A word after the refusal, or work on another call, and the turn went on past it:
        // its end was not the refusal's. The refused call's own failure is reported after.
        let went_on = turn[at..].iter().any(|entry| match entry {
            Entry::Message { text, .. } => !text.trim().is_empty(),
            Entry::Tool { id, .. } | Entry::ToolUpdate { id, .. } => id != call,
            Entry::Permission { .. } | Entry::Question { .. } => true,
            _ => false,
        });
        if went_on {
            return None;
        }

        // The title is the agent's own text: a backtick in it would end the code span, and
        // what follows would read as Postil's words in the prompt.
        Some(title.and_then(sanitize_denied_label).map_or_else(
            || "a tool call".to_owned(),
            |title| format!("`{}`", title.replace('`', "'")),
        ))
    }

    /// The agent's reply: its message parts joined, a blank line between messages.
    ///
    /// Folded as the page folds it (`ui/run-fold.js`, `foldRun`; `ui/run-reply.js`, `replyText`),
    /// so the two read the same text: a part joins the message before it when it has the same
    /// message id (or none) and no step was drawn between them, and each message is trimmed.
    /// A part with the id of an earlier message joins that one across the steps between them,
    /// when it carries on mid-sentence ([`carries_on`]): the calls of agents that run in the
    /// background land in the middle of a sentence.
    /// A step drawn is a thought, a request, a failure, Postil's ask for a missing report, or
    /// a tool call the run has not seen before; a repeated report of a known call changes its
    /// step in place. A notice that the agent sent something unreadable is drawn after the
    /// message it landed in, which goes on across it. Without this, an agent with no message ids
    /// would run a report's fence on from the text before a tool call, and no block would
    /// start a line; and the block the report keeps would not be found in the page's text.
    pub(super) fn reply(&self) -> String {
        self.messages().join("\n\n")
    }

    /// The agent's messages in order, each trimmed, as [`RunState::reply`] joins them.
    fn messages(&self) -> Vec<String> {
        let mut messages: Vec<String> = Vec::new();
        // The last thing drawn, when it is a message: where it is, and its id.
        let mut last: Option<(usize, Option<&str>)> = None;
        let mut by_id: HashMap<&str, usize> = HashMap::new();
        let mut calls: HashSet<&str> = HashSet::new();
        for entry in &self.entries {
            match entry {
                Entry::Message { text, message } => {
                    let id = message.as_deref();
                    let open = last
                        .filter(|(_, open)| *open == id)
                        .map(|(at, _)| at)
                        .or_else(|| {
                            let at = *by_id.get(id?)?;
                            carries_on(&messages[at], text).then_some(at)
                        });
                    let at = if let Some(at) = open {
                        messages[at].push_str(text);
                        at
                    } else {
                        messages.push(text.clone());
                        messages.len() - 1
                    };
                    if let Some(id) = id {
                        by_id.insert(id, at);
                    }

                    last = Some((at, id));
                }
                Entry::Tool { id, .. } | Entry::ToolUpdate { id, .. } => {
                    if calls.insert(id) {
                        last = None;
                    }
                }
                Entry::Thought { .. }
                | Entry::Permission { .. }
                | Entry::Question { .. }
                | Entry::Unasked { .. }
                | Entry::ReportAsked { .. }
                | Entry::GoOnAsked { .. }
                | Entry::Failed { .. } => last = None,
                // Something the agent sent that Postil could not read is no part of its
                // reply: Grok answers a request of its own ("skills-reload") mid-message, with
                // no message ids to join the parts again across it (issue #293).
                Entry::Unreadable { .. }
                | Entry::Started
                | Entry::SessionNotice { .. }
                | Entry::Effort(_)
                | Entry::AgentNotStarted
                | Entry::Plan { .. }
                | Entry::Answer { .. }
                | Entry::Reply { .. }
                | Entry::CancelRequested
                | Entry::Ended { .. }
                | Entry::Findings { .. }
                | Entry::Report { .. }
                | Entry::NoReport { .. }
                | Entry::PullText { .. }
                | Entry::NoAnalysis { .. }
                | Entry::Undone { .. }
                | Entry::Snapshot { .. } => {}
            }
        }

        messages
            .iter()
            .map(|message| message.trim().to_owned())
            .collect()
    }

    /// The entry that logs the pull request's title and text this run's agent wrote between
    /// marks, read from the last of its messages that holds them whole: a draft of them in
    /// an earlier message is not the one it ended on. `None` when no message holds them. Any
    /// evidence the agent put in the text stays out of it ([`crate::standards::strip_evidence`]).
    pub(super) fn written_pull_text(&self) -> Option<Entry> {
        self.messages().iter().rev().find_map(|message| {
            let written = crate::written::parse(message, crate::written::PULL_REQUEST)?;
            Some(Entry::PullText {
                title: written.title,
                body: crate::standards::strip_evidence(&written.body),
                block: message[written.span].to_owned(),
            })
        })
    }

    /// [`RunState::reply`] without the pull request's block the run logged with its end
    /// ([`Entry::PullText`]): what the stage's own output, such as a judge's verdicts, is
    /// read from, so that nothing in the pull request's text is taken for it.
    pub(super) fn reply_without_pull_text(&self) -> String {
        let reply = self.reply();
        let block = self.pull_block();
        match block.and_then(|block| Some((reply.rfind(block)?, block.len()))) {
            Some((at, len)) => format!("{}{}", &reply[..at], &reply[at + len..]),
            None => reply,
        }
    }

    /// The pull request's title and text the run logged with its end ([`Entry::PullText`]).
    pub(super) fn pull_text(&self) -> Option<(String, String)> {
        self.last(|entry| match entry {
            Entry::PullText { title, body, .. } => Some((title.clone(), body.clone())),
            _ => None,
        })
    }

    /// Latest human-readable tool/thought activity for live Planning Mode status display.
    pub(super) fn latest_activity(&self) -> Option<String> {
        self.last(|entry| match entry {
            Entry::Tool { title, .. } if !title.trim().is_empty() => Some(title.clone()),
            Entry::Thought { .. } => Some("Thinking…".to_owned()),
            _ => None,
        })
    }

    /// Latest permission request answered with a `Reject*` option, together with whether any
    /// non-whitespace agent message was emitted after that rejection. Used to explain why an
    /// agent ended its turn without completing its structured output (e.g. `agy acp` aborting a
    /// read-only turn after a shell command was blocked).
    pub(super) fn last_denied_permission(&self) -> Option<DeniedPermission> {
        let last_msg_idx = self.entries.iter().rposition(|entry| match entry {
            Entry::Message { text, .. } => !text.trim().is_empty(),
            _ => false,
        });
        self.entries
            .iter()
            .enumerate()
            .rev()
            .find_map(|(ans_idx, entry)| {
                let Entry::Answer {
                    request,
                    option: Some(chosen),
                } = entry
                else {
                    return None;
                };
                let (tool_call, title) = self.last(|entry| match entry {
                    Entry::Permission {
                        request: asked,
                        tool_call,
                        title,
                        options,
                    } if asked == request && rejects(options, chosen) => {
                        Some((tool_call.as_str(), title.as_deref()))
                    }
                    _ => None,
                })?;
                // With no title of its own, the call's latest command, else its latest title.
                let raw = title
                    .and_then(non_blank)
                    .or_else(|| {
                        self.last(|entry| match entry {
                            Entry::ToolUpdate { id, command, .. }
                            | Entry::Tool { id, command, .. }
                                if id == tool_call =>
                            {
                                command.as_deref().and_then(non_blank)
                            }
                            _ => None,
                        })
                    })
                    .or_else(|| {
                        self.last(|entry| match entry {
                            Entry::ToolUpdate { id, title, .. } if id == tool_call => {
                                title.as_deref().and_then(non_blank)
                            }
                            Entry::Tool { id, title, .. } if id == tool_call => non_blank(title),
                            _ => None,
                        })
                    });
                let label = raw.and_then(sanitize_denied_label);
                let after_last_message = last_msg_idx.is_none_or(|msg_idx| ans_idx > msg_idx);

                Some(DeniedPermission {
                    label,
                    after_last_message,
                })
            })
    }

    /// Whether this run is a completed writable follow-up turn (not read-only, not a review,
    /// and ended without failure or cancellation).
    pub(super) fn is_completed_writable_follow_up(&self) -> bool {
        !self.header.read_only
            && self.header.follow_up.is_some()
            && self.header.review.is_none()
            && self.failure_reason().is_none()
            && self.status() == Status::Ended
    }

    /// Summary inputs from a finished run for prefilling a pull-request description: the
    /// agent's last message, which is what it concluded (with the logged report block and the
    /// pull request text block removed), never the messages before it, which say what it was
    /// doing in the middle of its turn; the structured author [`Report`] if present; and
    /// distinct passing verification commands executed by tool calls. A run that ended with no
    /// report ([`Entry::NoReport`]) gives no reply: what it ended on may say only that its work
    /// goes on, as Claude's did while subagents it started still ran (issue #229).
    pub(super) fn pr_run_summary(&self) -> PrRunSummary {
        let report = self.report();
        let unreported = report.is_none()
            && self
                .entries
                .iter()
                .any(|entry| matches!(entry, Entry::NoReport { .. }));
        let mut reply = if unreported {
            String::new()
        } else {
            self.messages().pop().unwrap_or_default()
        };

        let report_block = report.as_ref().map(|report| report.block.as_str());
        for block in [report_block, self.pull_block()].into_iter().flatten() {
            if !block.is_empty()
                && let Some(idx) = reply.rfind(block)
            {
                let before = reply[..idx].trim_end();
                let after = reply[idx + block.len()..].trim_start();
                reply = match (before.is_empty(), after.is_empty()) {
                    (true, true) => String::new(),
                    (false, true) => before.to_owned(),
                    (true, false) => after.to_owned(),
                    (false, false) => format!("{before}\n\n{after}"),
                };
            }
        }

        PrRunSummary {
            reply: reply.trim().to_owned(),
            report,
        }
    }

    /// Adds what this turn ran and claims to `evidence`, when it may write: one that only reads
    /// changes nothing, and its checks are not the author's.
    pub(super) fn add_evidence(&self, evidence: &mut Evidence) {
        if !self.header.only_reads() {
            evidence.read(&self.entries, self.report().as_ref());
        }
    }

    /// Failure, read-only undo, or non-`EndTurn` cancellation message recorded on this run.
    pub(super) fn failure_reason(&self) -> Option<String> {
        self.failure().or_else(|| {
            self.last(|entry| match entry {
                Entry::Ended {
                    reason: StopReason::Cancelled,
                } => Some("Stopped".to_owned()),
                Entry::Ended { reason } if *reason != StopReason::EndTurn => {
                    Some(format!("Stopped ({reason:?})"))
                }
                _ => None,
            })
        })
    }

    /// The run's work as a reviewer reads it: its prompt, its reply, the diffs of its
    /// finished tool calls, each call's last report, in the order the calls were made, and
    /// the author's report when it gave one.
    pub(super) fn work(&self) -> Work {
        let diffs = self
            .completed_outputs()
            .filter_map(|output| match output {
                Output::Diff {
                    path,
                    old_text,
                    new_text,
                } => Some(Diff {
                    path: path.clone(),
                    before: old_text.clone(),
                    after: new_text.clone(),
                }),
                Output::Text { .. } => None,
            })
            .collect();
        let report = self.report();
        Work {
            prompt: self.header.prompt.clone(),
            reply: self.reply(),
            diffs,
            unshown: Vec::new(),
            report,
            memories: MemoryBlock::default(),
        }
    }

    /// Whether any completed tool call produced a diff, without cloning diff bodies or building
    /// the full reply.
    pub(super) fn has_completed_diffs(&self) -> bool {
        self.completed_outputs()
            .any(|output| matches!(output, Output::Diff { .. }))
    }

    /// The file paths of diffs from completed tool calls, in call order, without cloning diff
    /// bodies or building the reply.
    pub(super) fn edited_paths(&self) -> Vec<String> {
        self.completed_outputs()
            .filter_map(|output| match output {
                Output::Diff { path, .. } => Some(path.clone()),
                Output::Text { .. } => None,
            })
            .collect()
    }

    /// What the completed tool calls last showed, in the order the calls were made.
    fn completed_outputs(&self) -> impl Iterator<Item = &Output> {
        self.tool_calls()
            .into_iter()
            .filter(|call| call.2)
            .flat_map(|call| call.1)
    }

    /// Each tool call's id, the output it last showed and whether it completed, in the order
    /// the calls were first reported. A change to a call the log never started is a call too,
    /// as the page shows it (`ui/run-fold.js`, `foldMore`): an agent that reports an edit that way
    /// still made it, and a run that may only read is asked for its diffs here.
    fn tool_calls(&self) -> Vec<(&str, &[Output], bool)> {
        let mut calls: Vec<(&str, &[Output], bool)> = Vec::new();
        let mut index_by_id: HashMap<&str, usize> = HashMap::new();
        for entry in &self.entries {
            match entry {
                Entry::Tool {
                    id, status, output, ..
                } => {
                    let done = *status == ToolCallStatus::Completed;
                    if let Some(&idx) = index_by_id.get(id.as_str()) {
                        calls[idx] = (id, output, done);
                    } else {
                        index_by_id.insert(id.as_str(), calls.len());
                        calls.push((id, output, done));
                    }
                }
                Entry::ToolUpdate {
                    id, status, output, ..
                } => {
                    let idx = *index_by_id.entry(id.as_str()).or_insert_with(|| {
                        calls.push((id, &[], false));
                        calls.len() - 1
                    });
                    let call = &mut calls[idx];
                    if let Some(output) = output {
                        call.1 = output;
                    }

                    if let Some(status) = status {
                        call.2 = *status == ToolCallStatus::Completed;
                    }
                }
                _ => {}
            }
        }

        calls
    }

    /// Whether this process runs the run and it has not ended.
    pub(super) fn live(&self) -> bool {
        self.lock.is_some()
    }

    /// Adds `entry`, recorded at `at`. Returns how the run ended when `entry` ended it.
    fn record(&mut self, entry: Entry, at: Option<u64>) -> Option<RunOutcome> {
        let outcome = self.apply(&entry, at);

        self.entries.push(entry);
        self.times.push(at);

        outcome
    }

    /// The entries from number `after` on, each with its time.
    fn stamped_from(&self, after: usize) -> Vec<Stamped<Entry>> {
        self.entries
            .iter()
            .zip(&self.times)
            .skip(after)
            .map(|(entry, at)| Stamped {
                entry: entry.clone(),
                at: *at,
            })
            .collect()
    }

    /// Keeps the fields that sum up the entries current with one more, recorded at `at`.
    /// Returns how the run ended when `entry` ended it.
    fn apply(&mut self, entry: &Entry, at: Option<u64>) -> Option<RunOutcome> {
        if matches!(entry, Entry::Ended { .. } | Entry::Failed { .. }) {
            // Not before its start, should the clock have been set back since.
            self.ended_at = at.map(|at| at.max(self.header.started_at));
        }
        match entry {
            Entry::Started => self.started = true,
            Entry::CancelRequested => self.cancel_requested = true,
            Entry::Permission { request, .. } | Entry::Question { request, .. } => {
                self.requested.insert(*request);
            }
            Entry::Answer { request, .. } | Entry::Reply { request, .. } => {
                self.answered.insert(*request);
            }
            Entry::Ended { reason } => {
                self.finish(Status::Ended);
                return Some(if matches!(reason, StopReason::Cancelled) {
                    RunOutcome::Cancelled
                } else {
                    RunOutcome::Ended
                });
            }
            Entry::Failed { .. } => {
                self.finish(Status::Failed);
                return Some(RunOutcome::Failed);
            }
            // The run is not failed: the worktree was put back, and what the agent said stands
            // (docs/review-assist-plan.md, "Corrections to the design", 3).
            Entry::Undone { text } => {
                self.problem.get_or_insert_with(|| text.clone());
            }
            Entry::SessionNotice { notice } => self.session_notice = Some(notice.clone()),
            Entry::Effort(ran) => self.effort = ran.clone(),
            Entry::NoAnalysis { problem } => {
                self.problem.get_or_insert_with(|| problem.clone());
            }
            Entry::Tool { id, tool, .. }
            | Entry::ToolUpdate {
                id,
                tool: Some(tool),
                ..
            } => {
                self.kinds.insert(id.clone(), *tool);
            }
            Entry::Message { .. }
            | Entry::Thought { .. }
            | Entry::ToolUpdate { tool: None, .. }
            | Entry::Plan { .. }
            | Entry::Unreadable { .. }
            | Entry::Unasked { .. }
            | Entry::Findings { .. }
            | Entry::Report { .. }
            | Entry::NoReport { .. }
            | Entry::ReportAsked { .. }
            | Entry::GoOnAsked { .. }
            | Entry::PullText { .. }
            | Entry::AgentNotStarted
            | Entry::Snapshot { .. } => {}
        }
        None
    }

    fn finish(&mut self, end: Status) {
        self.end = Some(end);
        self.log = None;

        // Only a live run's writes use these, and a thread's latest run is kept after it
        // ended: an output held back can be a megabyte.
        self.outputs = HashMap::new();
        self.write_buf = Vec::new();

        // Another window may start a run in the thread now, or end it.
        self.lock = None;
    }

    /// The tree of the run's snapshot at `point`, when one was taken.
    pub(super) fn snapshot(&self, point: Point) -> Option<&str> {
        self.entries.iter().find_map(|entry| match entry {
            Entry::Snapshot { point: at, tree } if *at == point => Some(tree.as_str()),
            _ => None,
        })
    }

    pub(super) fn status(&self) -> Status {
        if let Some(end) = self.end {
            return end;
        }

        if !self.live() {
            return Status::Unfinished;
        }

        if !self.started {
            return Status::Starting;
        }

        if self.cancel_requested {
            return Status::Cancelling;
        }

        if self.requested.difference(&self.answered).next().is_some() {
            return Status::Waiting;
        }

        Status::Running
    }

    /// The first request of the live run that is still open: a permission request nobody
    /// answered, or a question. `None` once the run ended, and while none is open.
    pub(super) fn open_request(&self) -> Option<OpenRequest> {
        self.open_requests().next()
    }

    /// Request `number` of the live run, while it is open.
    pub(super) fn open_request_numbered(&self, number: usize) -> Option<OpenRequest> {
        self.open_requests().find(|open| open.number == number)
    }

    /// The live run's open requests, the first asked first.
    fn open_requests(&self) -> impl Iterator<Item = OpenRequest> + '_ {
        let waiting = self.status() == Status::Waiting;
        let open = move |request: &usize| waiting && !self.answered.contains(request);
        self.entries.iter().filter_map(move |entry| match entry {
            Entry::Permission { request, title, .. } if open(request) => Some(OpenRequest {
                number: *request,
                kind: RequestKind::Permission,
                title: title.clone().unwrap_or_else(|| "a tool call".to_owned()),
            }),
            Entry::Question {
                request, message, ..
            } if open(request) => Some(OpenRequest {
                number: *request,
                kind: RequestKind::Question,
                title: message.clone(),
            }),
            _ => None,
        })
    }

    /// When the run started, in seconds since the Unix epoch.
    pub(super) const fn started_at(&self) -> u64 {
        self.header.started_at
    }
}

/// What an agent asks the engineer for ([`RunState::open_request`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum RequestKind {
    /// To allow a tool call.
    Permission,
    /// To answer a question, a form of the agent's.
    Question,
}

/// A request of a live run that waits for the engineer's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OpenRequest {
    /// The agent's number for it, as the log gives it.
    pub(crate) number: usize,
    pub(crate) kind: RequestKind,
    /// The tool call it asks for, or the question's words.
    pub(crate) title: String,
}

/// Details of the latest rejected permission request in a run log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DeniedPermission {
    /// Bounded, single-line, secret-redacted title/command of the blocked tool call (`None` if
    /// unnamed or redacted).
    pub(super) label: Option<String>,
    /// True when no non-whitespace agent message was emitted after this rejection.
    pub(super) after_last_message: bool,
}

impl DeniedPermission {
    /// Formats a human-readable phrase describing the blocked or rejected tool call without
    /// stuttering when the tool had no displayable label.
    pub(super) fn describe(&self, read_only: bool) -> String {
        match (&self.label, read_only) {
            (Some(tool), true) => format!("read-only mode blocked tool call `{tool}`"),
            (None, true) => "read-only mode blocked a tool call".to_owned(),
            (Some(tool), false) => format!("tool call `{tool}` was rejected"),
            (None, false) => "a tool call was rejected".to_owned(),
        }
    }
}

/// Sanitizes a denied tool title/command for error messages: collapses to one line, strips
/// sensitive credential-bearing commands, and bounds length to 120 characters.
pub(crate) fn sanitize_denied_label(raw: &str) -> Option<String> {
    let single = crate::review::one_line(raw);
    if single.is_empty() || contains_sensitive_token(&single) {
        return None;
    }
    Some(shortened(single))
}

/// `line` cut to 120 characters, the last of them an ellipsis when it was longer.
pub(super) fn shortened(line: String) -> String {
    if line.chars().count() <= 120 {
        return line;
    }
    let cut: String = line.chars().take(119).collect();
    format!("{cut}…")
}

/// Whether the option `chosen` of a permission request's `options` refuses the call.
fn rejects(options: &[Choice], chosen: &str) -> bool {
    options.iter().any(|option| {
        option.id == chosen
            && matches!(
                option.kind,
                PermissionKind::RejectOnce | PermissionKind::RejectAlways
            )
    })
}

/// Summary inputs extracted from a run log for prefilling a pull-request description.
#[derive(Debug, Clone)]
pub(super) struct PrRunSummary {
    pub(super) reply: String,
    pub(super) report: Option<Report>,
}

/// Conservative check for credentials or secret-bearing environment assignments in a shell
/// command so they are never copied into a GitHub pull request description.
pub(super) fn contains_sensitive_token(cmd: &str) -> bool {
    const SENSITIVE_PARTS: &[&str] = &[
        "authorization:",
        "bearer ",
        "ghp_",
        "github_pat_",
        "sk-",
        "xoxb-",
    ];
    const SENSITIVE_ENV_PARTS: &[&str] = &[
        "token",
        "secret",
        "key",
        "pass",
        "pwd",
        "auth",
        "cred",
        "cookie",
        "dsn",
        "database_url",
    ];

    let lower = cmd.to_ascii_lowercase();
    if SENSITIVE_PARTS.iter().any(|part| lower.contains(part)) {
        return true;
    }

    // URL with embedded credentials (`scheme://user:pass@host`).
    if let Some(idx) = lower.find("://") {
        let after = &lower[idx + 3..];
        let authority = after.split(['/', ' ', '\t']).next().unwrap_or("");
        if authority.contains('@') && authority.contains(':') {
            return true;
        }
    }

    cmd.split_whitespace()
        .filter_map(|word| Some(word.split_once('=')?.0))
        .filter(|name| name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
        .any(|name| {
            let name = name.to_ascii_lowercase();
            SENSITIVE_ENV_PARTS.iter().any(|part| name.contains(part))
        })
}

/// The program that `word` starts, less its folder.
fn program(word: &str) -> String {
    word.rsplit('/').next().unwrap_or(word).to_ascii_lowercase()
}

/// The `words` of a command from the tool it runs on: past `uv run` and the like, and its options.
fn past_runners<'a, 'b>(mut words: &'b [&'a str]) -> &'b [&'a str] {
    /// What runs the command after it.
    const RUNNERS: &[(&str, &str)] = &[
        ("uv", "run"),
        ("poetry", "run"),
        ("python", "-m"),
        ("python3", "-m"),
        ("pnpm", "exec"),
        ("pnpm", "dlx"),
        ("yarn", "exec"),
        ("npm", "exec"),
    ];
    /// Their options that take the word after them.
    const VALUED: &[&str] = &[
        "--with",
        "--extra",
        "--group",
        "--package",
        "--python",
        "-p",
        "-u",
        "--directory",
        "--project",
    ];

    while let [first, rest @ ..] = words {
        let bin = program(first);
        words = match rest {
            [second, rest @ ..] if RUNNERS.contains(&(bin.as_str(), *second)) => rest,
            _ if matches!(bin.as_str(), "sudo" | "bunx") => rest,
            _ => break,
        };
        while let [option, rest @ ..] = words
            && option.starts_with('-')
        {
            words = if VALUED.contains(option) {
                rest.get(1..).unwrap_or_default()
            } else {
                rest
            };
        }
    }

    words
}

/// Whether the `words` of one shell command, with nothing before the command itself, run a test,
/// lint, format, or build check: they start with it, rather than merely name one as `rg`, `echo`
/// or `git log` may.
pub(super) fn names_a_check<'a>(words: impl Iterator<Item = &'a str>) -> bool {
    /// A check, whatever follows.
    const TOOLS: &[&str] = &[
        "pytest",
        "oxlint",
        "oxfmt",
        "eslint",
        "prettier",
        "tsc",
        "ruff",
        "mypy",
        "pyright",
        "playwright",
        "vitest",
        "jest",
    ];
    /// It says of itself, lists or builds the tests, and checks nothing.
    const NO_CHECK: &[&str] = &[
        "--version",
        "-V",
        "--help",
        "-h",
        "--no-run",
        "--list",
        "-list",
        "--collect-only",
        "--listTests",
        "show-report",
    ];
    /// How the scripts and targets of a repository that check it are named.
    const NAMES: &[&str] = &["test", "lint", "check", "typecheck", "type-check", "build"];

    let words: Vec<&str> = words.collect();
    if words.iter().any(|word| NO_CHECK.contains(word)) {
        return false;
    }

    let Some((first, rest)) = past_runners(&words).split_first() else {
        return false;
    };
    let bin = program(first);
    if rest.first() == Some(&"install") && !bin.starts_with("mvn") {
        return false;
    }
    // `test:unit`, `check.sh`.
    let named = |word: &str| {
        let name = word.rsplit('/').next().unwrap_or(word);

        NAMES.contains(&name.split([':', '.']).next().unwrap_or(name))
    };
    // The tool's own command: past `+nightly`, options, and the folder one names.
    let mut own = rest.iter().enumerate().filter(|(at, word)| {
        let folder = at.checked_sub(1).is_some_and(|before| {
            matches!(
                rest[before],
                "--prefix" | "-C" | "--dir" | "--cwd" | "--manifest-path"
            )
        });

        !folder && !word.starts_with(['+', '-'])
    });
    let mut next = || own.next().map_or("", |(_, word)| *word);
    // `prettier@3`.
    if TOOLS.contains(&bin.split('@').next().unwrap_or(&bin)) {
        return true;
    }

    match bin.as_str() {
        "cargo" => matches!(
            next(),
            "test" | "clippy" | "check" | "fmt" | "build" | "nextest"
        ),
        "go" => matches!(next(), "test" | "vet" | "build"),
        "node" => rest.contains(&"--test"),
        "npm" | "pnpm" | "yarn" | "bun" => match next() {
            "run" => named(next()),
            script => named(script),
        },
        // `make -n` prints what it would do.
        "make" | "just" => {
            !rest
                .iter()
                .any(|word| matches!(*word, "-n" | "--dry-run" | "--just-print"))
                && named(next())
        }
        "gradle" | "gradlew" => {
            !rest.iter().any(|word| matches!(*word, "-m" | "--dry-run")) && named(next())
        }
        // Maven names what it does in its own words.
        "mvn" | "mvnw" => rest
            .iter()
            .any(|word| matches!(*word, "test" | "verify" | "package" | "install" | "compile")),
        // `bash -n` only parses the script.
        "sh" | "bash" | "zsh" => {
            let mut flags = rest.iter().take_while(|word| word.starts_with('-'));
            let parses = flags.any(|word| word.contains('n'));
            let script = next();
            !parses
                && script.contains('.')
                && (named(script) || script.ends_with("comment-width.sh"))
        }
        _ => first.ends_with("scripts/comment-width.sh") || (first.contains(".sh") && named(first)),
    }
}

mod storage;
#[cfg(test)]
pub(super) use storage::logged_command;
use storage::{
    MAX_CALL_OUTPUT, Recorded, cannot_write, entry_of, highest_run, hold_run_lock, json_line,
    last_run, live_threads, open_log, record_last_run,
};
#[cfg(test)]
use storage::{MAX_OUTPUT, capped, capped_diff, outputs};
pub(super) use storage::{
    cannot_read, held_threads, hold_thread_lock, log_file, read_header, remove_log,
    remove_thread_lock, run_number, run_numbers, try_run_lock,
};

/// Whether `part`, a later part of the message `open` with steps drawn between the two, goes on
/// in its sentence rather than starting a new block: the agent's parts keep their own spaces, so
/// text that follows a finished sentence with none is a block of its own. So is a fenced one,
/// which is read only where it starts a line. `ui/run-fold.js` has the same rule.
fn carries_on(open: &str, part: &str) -> bool {
    !part.starts_with("```")
        && (!open.ends_with(['.', ':', '!', '?', '`']) || part.starts_with(char::is_whitespace))
}

#[cfg(test)]
mod tests;
