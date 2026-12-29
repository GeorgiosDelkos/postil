//! Runs: notes sent to the agent as one prompt, and everything the agent reports back.
//!
//! A [`Runner`] belongs to the open project. Each send starts a thread, which works in a
//! worktree and on a branch of its own (`thread.rs`, docs/design.md "Worktrees"). The runner
//! holds a [`Slot`] per thread, and keeps each thread's agent alive between its runs, with its
//! session, so a follow-up reaches the same conversation; the owner chose this over a fresh
//! agent per run on 2026-11-23. An agent is replaced when a run names another agent or it
//! exited, let go when the window needs its place ([`Slots::make_room`]), and stopped when its
//! thread ends, the project closes or the app quits.
//!
//! Threads run side by side, one run at a time each: a live run holds an exclusive lock on its
//! thread's `threads/<id>.lock`, so another window cannot start one there either, and at most
//! [`MAX_LIVE`] runs are live in a repository, counted across windows. Ending or forgetting a
//! thread takes its lock, so no window's agent works in a worktree being freed.
//!
//! The run log, a run's record in memory and on disk, is in [`log`]; ending and forgetting
//! threads in [`ending`]; the words a fresh agent is told of a thread in [`prompts`]; and
//! reopening a thread's session once its agent ended, for a follow-up, in [`resume`].
//!
//! # Stopping
//!
//! Stop asks the agent to cancel the turn (`session/cancel`). An agent that is still
//! starting is killed instead, and the run ends at once: a start can take minutes. Asked
//! again from [`FORCE_AFTER`] on, Stop kills an agent that did not stop, so a hung agent never
//! holds the working tree; a second Stop sooner is the same request.
//!
//! # Threads and locks
//!
//! Requests from the page run on the page workers (`shell.rs`), the agent's events on its
//! reader thread, and an agent's start on a thread of its own. A review's next stage starts
//! on the reader thread of the stage that ended ([`Runner::advance`]). Locks are always
//! taken in this order: `runs/active.lock`, a thread's `threads/<id>.lock`, the runner's
//! [`Slots`], the repository's snapshot lock (inside [`Repo::snapshot`], which takes no other),
//! a run's state, then the agent connection's own locks (inside [`Agent`]'s methods, which take
//! none of the others). The record's `threads.lock` (inside `thread.rs`, which takes no other)
//! may be taken while the slots are held, so nothing that holds it may take them.
//!
//! The pipelines' lock (`Runner::pipelines`) comes after `runs/active.lock`, a thread's lock, the
//! slots and a run's state: each may be held as it is taken (a launch saves its stage inside
//! [`Run::create`], [`Runner::seal_if_idle`] asks for an active pipeline with the slots held, and a
//! turn's end asks whether its run is a stage with the run's state held). So nothing that holds it
//! takes one of those, tells the page or runs git. Two locks come right before it, and are held
//! with it: `starting_pipelines`, to check that an issue or pull request has one pipeline, and
//! `pipeline_waits`. Those a save, a claim or a lookup takes come after it, in no order among
//! themselves, as it is held around them: `pipelines_stamp`, `pipelines_unsaved`,
//! `pipeline_runs_on_disk`, `owner` with the locks of `pipeline::shared_owner_lock`, and the file's
//! own `pipelines.lock`, which another window may hold while it saves.
//!
//! [`Runner::launch`] reserves its slot under [`Slots`] (`Slot::launching`,
//! `Slots::launching_analysis`, `Slots::launching_notes`) and releases [`Slots`] before calling
//! `create_run` (`runs/active.lock` and `threads/<id>.lock`) and `place` (worktree open/commit),
//! preserving `threads/<id>.lock` -> [`Slots`] everywhere and keeping blocking file locks and git
//! subprocesses off [`Slots`]. Ending, forgetting, or evicting a thread checks busyness, acquires
//! `threads/<id>.lock`, and re-checks [`Slots`] before mutating state. No snapshot is taken under
//! a run's state. Answering permissions in `auto_answer` runs outside [`Slots`] through
//! `PermissionResponder`. A read-only run's check and undo as its turn ends (`status`, `branch`,
//! `rev-parse`, `checkout -B`, `clean`) and the snapshot after a run run with no slots held; a
//! forced Stop or a close that asks for either meanwhile waits for it to end ([`Run::wait_while`]),
//! so two never run at once in one worktree, and the run does not end under them.
//!
//! `review.lock` (inside `notes.rs`) and `analysis.lock` (inside `analysis.rs`) are the
//! innermost locks: whatever holds one reads and writes files only, and takes no slots,
//! `runs/active.lock` or thread lock. An analysis run's merge takes `analysis.lock` on its
//! agent's reader thread as its turn ends ([`finish_analysis`]), with no slots held and while
//! the run still holds its thread's lock, for the read, the merge and the save of the file:
//! milliseconds, since the reply's citations are checked before it is taken. An ask saves its note
//! under `review.lock` inside [`Run::create`] (`runs/active.lock`, outside [`Slots`]), and an
//! analysis run that moves `checked` updates `analysis.lock` there too, rolling back if the
//! launch fails before the run log exists. The page is told about every change through `notify`,
//! and fetches what it has not seen.

mod check;
mod conflicts;
pub(crate) use conflicts::CONFLICT_RULES;
mod ending;
mod events;
mod evidence;
mod log;
pub(crate) mod pipeline;
mod prompts;
mod pull;
mod resume;
mod room;
mod slots;
mod stage_limits;
mod start;

pub(crate) use ending::Ending;
use events::{begin, checked_run_number, edited_files, kept_agent, no_snapshot};
#[cfg(test)]
use events::{
    ends_merge_tool_call, is_destructive_tool_call, is_github_write_tool_call, is_merge_tool_call,
    permission_kinds,
};
pub(crate) use events::{go_on_prompt, is_read_only_tool_call};
pub(crate) use log::{GO_ON_LIMIT, OpenRequest, RequestKind, sanitize_denied_label};
pub(crate) use pull::{OpenOnly, OpenedPullRequest, PullText, ThreadView};
use resume::ReopenFrom;
pub(crate) use room::FLOOR;
#[cfg(test)]
pub(crate) use room::TestDisk;
pub(crate) use slots::StartedUpdate;
use slots::{
    Chain, Content, Conversation, Created, Held, NewRun, Pending, Place, Released, ReviewSnapshots,
    Slot, Slots, Worktree, analysis_under_way,
};
pub(crate) use stage_limits::StageLimits;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::Value;

#[cfg(test)]
use crate::acp::ToolKind;
use crate::acp::{ElicitationReply, StopReason};
use crate::agents::{self, AgentChoice, Scanner};
use crate::analysis::{self, AnalysisJob, CommitId, Plan, Planned};
use crate::effort::EffortRan;
use crate::error::{Error, Result, error_chain};
use crate::memory::Memory;
use crate::notes::{self, NewNote, Prompt, Review};
use crate::panics;
use crate::profile::PromptProfile;
use crate::repo::{Change, ChangedPath, Repo};
use crate::report;
#[cfg(test)]
use crate::review::Work;
use crate::review::{self, Stage};
use crate::run::log::{
    Changes, ContextFill, Entry, FollowUp, Opening, Origin, Point, Remember, Run, RunIndexEntry,
    RunView, ThreadContext, cannot_read, log_file, read_header, read_summary, remove_thread_lock,
    run_number, run_numbers, try_run_lock, unreadable_summary,
};
use crate::run::prompts::{edited_once, fresh_draft, fresh_follow_up, notes_asked, thread_files};
use crate::sandbox::SandboxMode;
use crate::settings::TeamMemory;
use crate::skills::{self, SkillAccess, SkillTask};
use crate::standards;
use crate::sync::lock;
use crate::thread::{self, Mode, State, Thread};
use crate::usage::ledger::LedgerSink;

/// Told to a kept author whose follow-up comes after a review ran beside it (`Slot::park`), or
/// to a reopened session after one ([`Runner::reviewed_since`]):
/// the review's judge may have changed files since the author's last turn.
pub(crate) const REVIEWED_SINCE: &str = "A review of this thread ran since your last turn, and \
    its judge may have changed files: read again what you rely on before you change it.";

/// A follow-up's prompt to the conversation that ran the followed run, kept or reopened: the
/// engineer's words `text`, then, in a thread that works, [`REVIEWED_SINCE`] when a review
/// ran since (`reviewed`) and the ask for a report. After the words, so the page tells this
/// prompt from a fresh agent's by its start (`ui/status.js`, `freshAgent`). A thread that
/// only reads asks for no report, and its agent was told the rules.
fn same_conversation_prompt(text: &str, mode: Mode, reviewed: bool) -> Prompt {
    let text = match (mode, reviewed) {
        (Mode::Work, true) => format!("{text}\n\n{REVIEWED_SINCE}\n\n{}", report::ASK_AGAIN),
        (Mode::Work, false) => format!("{text}\n\n{}", report::ASK_AGAIN),
        (Mode::Read, _) => text.to_owned(),
    };
    Prompt {
        text,
        files: Vec::new(),
    }
}

/// How long an agent may take to start, and then to open a session. Claude's adapter took
/// 4.3 s to open a session with npx's cache warm (2026-11-23); a first `npx` run downloads
/// the adapter, which takes tens of seconds on a slow link. Past this, the run fails with
/// the hint to run the agent in a terminal (an agent waiting for a browser sign-in never
/// answers). Stop ends the wait sooner.
const START_TIMEOUT: Duration = Duration::from_secs(120);

/// The effort a fresh agent starts a follow-up at ([`Runner::follow_up_at`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FollowEffort {
    /// What the followed run asked for: the engineer goes on with its work.
    Followed,
    /// The agent choice's own: the follow-up is a job of its own, a pull request's fixes.
    OfChoice,
}

/// How long after the first Stop a second one kills the agent. Arbitrary: longer than a double
/// click or a second Escape, short enough that a hung agent is not waited on. The page learns
/// when from [`RunView`]'s `force_in`.
const FORCE_AFTER: Duration = Duration::from_secs(3);

/// Bounded wait after `session/new` (outside `slots`) for the agent's initial
/// `available_commands_update` notification before reconciling skill directives. Agents like
/// Grok send it before `session/new` returns (0 ms wait); Claude and Antigravity send it
/// immediately after (~10-30 ms).
const AVAILABLE_COMMANDS_GRACE: Duration = Duration::from_millis(150);

/// Callback invoked after a pull request merges (inside Postil or confirmed via `gh pr view`)
/// so Site can prune the Hub cache, retire linked planning sessions, and retire sibling
/// pipelines for the repo.
pub(crate) type PrMergedCallback = Arc<dyn Fn(&Path, &MergedPull<'_>) + Send + Sync>;

/// A pull request that merged, and what goes with it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MergedPull<'a> {
    pub(crate) number: Option<u64>,
    /// Whether GitHub closed the issues it names ([`crate::github::MergeLanding`]).
    pub(crate) closes_issues: bool,
    /// Whether Postil merged it though it had just been closed on GitHub.
    pub(crate) was_closed: bool,
    /// The issues its own work was for: closed with it, or none when it closes none.
    pub(crate) issues: &'a [u64],
    /// The work item to keep all the same.
    pub(crate) skip_id: Option<&'a str>,
}

/// Says whether issue `number` of the repository is known to be closed on GitHub.
pub(crate) type IssueClosedCheck = Arc<dyn Fn(u64) -> bool + Send + Sync>;

/// Callback invoked after a draft pull request is opened via [`Runner::open_pull_request`] so
/// Site can immediately add it to the Hub PR list and trigger a background refresh.
pub(crate) type PrOpenedCallback = Arc<dyn Fn(&Path, pull::OpenedPullRequest) + Send + Sync>;

/// Told what came of the step Autopilot took for a pipeline it launched, in the repository at
/// the path: the pipeline as it is then, its [`pipeline::AutopilotEnd`] set.
pub(crate) type AutopilotEndedCallback = Arc<dyn Fn(&Path, &pipeline::PipelineRun) + Send + Sync>;

/// What Postil did to an open pull request of a thread on GitHub.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PrChange<'a> {
    /// Marked it ready for review.
    Ready,
    /// Pushed this commit to it.
    Pushed(&'a str),
}

/// Whether Autopilot is on now: turned off, it takes no further step of a pipeline it launched
/// (`Runner::take_autopilot_step`).
pub(crate) type AutopilotOnCheck = Arc<dyn Fn() -> bool + Send + Sync>;

/// Why the agent of this name is not to start a stage of Autopilot's: it is over the quota limit.
pub(crate) type QuotaCheck = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Told, with the repository's root, that a run there asks the engineer something nobody
/// answered for them, that the request was closed, that its pipeline's stage was stopped
/// as nobody answered in time ([`Runner::request_opened`], [`Runner::request_closed`]),
/// that its agent ran a gated call without asking ([`Runner::ran_unasked`]), or that a
/// pipeline stopped for the engineer ([`Runner::tell_where_it_stopped`]).
pub(crate) type RunRequestCallback = Arc<dyn Fn(&Path, &RunRequest) + Send + Sync>;

/// A request of a run left to the engineer, or a call its agent ran without asking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunRequest {
    pub(crate) run_id: String,
    /// The request; for [`RequestState::Unasked`], the call (its command, else its title) as a
    /// permission request numbered 0, as no request was made. For a pipeline that stopped for
    /// the engineer, what it stopped with, under a number of its own.
    pub(crate) request: OpenRequest,
    /// The issue or pull request of the pipeline whose thread the run is in, if it is one's.
    pub(crate) item: Option<(crate::lane::WorkKind, u64)>,
    pub(crate) state: RequestState,
}

/// Where a [`RunRequest`] the request callback is told of stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RequestState {
    /// It was just asked.
    Asked,
    /// It no longer waits for the engineer: answered, withdrawn, or ended with its turn.
    Closed,
    /// Its stage was stopped, nobody having answered within this long.
    Unanswered(Duration),
    /// No request was made: the agent ran the call without asking, and a gate of Postil's
    /// would have refused it (`run/events.rs`, `unasked_warning`). The call has run.
    Unasked,
    /// A stage of the pipeline failed.
    Failed,
    /// The pipeline's plan waits at its gate for the engineer's approval.
    Gate,
    /// The pipeline waits for the engineer's decision.
    Decision,
}

/// Callback invoked once GitHub took a change of a thread's pull request, so that the Hub shows
/// it and follows its checks. Arguments: `(repo_root, pr_url, change)`.
pub(crate) type PrChangedCallback = Arc<dyn Fn(&Path, &str, PrChange<'_>) + Send + Sync>;

/// Tells the page that something changed. In the app it wakes the event loop, which calls
/// the page; tests count the calls.
pub(crate) type Notify = Arc<dyn Fn() + Send + Sync>;

/// Prepared work and snapshots for starting a peer review chain.
struct ReviewInputs {
    notes: Vec<String>,
    work: review::Work,
    files: Vec<String>,
    snapshots: ReviewSnapshots,
}

/// The two nudges the page hears, each for what it then reads again.
#[derive(Clone)]
pub(crate) struct Signals {
    /// A run changed: the page reads its runs and pipelines. Called for every part of a
    /// reply an agent streams.
    pub(crate) run: Notify,
    /// The Hub changed, which is what `/api/hub`, `/api/hub/badge` or `/api/autopilot` answer:
    /// the page reads the Hub, or only its badge while the Hub is hidden. Never called for a
    /// run's part, or the badge would be read for each.
    pub(crate) hub: Notify,
}

#[cfg(test)]
impl Signals {
    /// A page that is told nothing.
    pub(crate) fn quiet() -> Self {
        Self {
            run: Arc::new(|| {}),
            hub: Arc::new(|| {}),
        }
    }

    /// A page told of the runs' changes through `run`, and not of the Hub's.
    pub(crate) fn runs(run: Notify) -> Self {
        Self {
            run,
            ..Self::quiet()
        }
    }
}

/// Mends the notes of `repo` that name a run whose log is gone, as one deleted before deleting
/// work let go of its notes left them (`notes::forget_gone_runs`, issue #375): each is
/// resolved with no run, its text kept. Done as a runner starts, under `runs/active.lock`,
/// as an ask is saved under its run's number before that run's log is made
/// ([`Run::create`]): with the lock held elsewhere, or no runs folder, it waits for the next
/// open. Only a run id Postil gives (`R4`) whose log is surely missing counts as gone: a log
/// that cannot be looked for is not.
fn forget_gone_runs_of_notes(repo: &Repo) {
    let dir = repo.runs_dir();
    if !dir.is_dir() {
        return;
    }

    let Some(_active) = try_run_lock(&dir) else {
        return;
    };

    let gone = |run: &str| {
        run_number(run).is_some() && matches!(log_file(&dir, run).try_exists(), Ok(false))
    };

    // An error shows at the next write of the notes, which reads the file as this did.
    drop(notes::forget_gone_runs(repo, gone));
}

/// Maximum number of disk-read historical runs cached in memory per [`Runner`].
const DISK_RUN_CACHE_CAP: usize = 8;

/// Maximum number of changed file paths included in a review's memory recall queries.
const MAX_REVIEW_QUERY_PATHS: usize = 16;

/// The most files a review reads from git rather than from the agent's own edits.
const MAX_DIFF_FILES: usize = 64;

/// The newest log on disk as [`Runner::view`] last read it, and the stamps of every log from
/// the newest down to it, which say whether a read now would find the same.
struct LatestOnDisk {
    stamps: Vec<LogStamp>,
    run: Option<Arc<Run>>,
}

/// A run log's number, length and modification time.
type LogStamp = (u64, u64, Option<std::time::SystemTime>);

/// The stamps of the logs in `dir` numbered `floor` or above, newest first; `None` when the
/// folder cannot be listed.
fn log_stamps(dir: &Path, floor: u64) -> Option<Vec<LogStamp>> {
    let mut numbers: Vec<u64> = run_numbers(dir)
        .ok()?
        .into_iter()
        .filter(|&number| number >= floor)
        .collect();
    numbers.sort_unstable_by(|a, b| b.cmp(a));
    Some(
        numbers
            .into_iter()
            .map(|number| {
                let meta = fs::metadata(log_file(dir, &format!("R{number}"))).ok();
                let len = meta.as_ref().map_or(0, fs::Metadata::len);
                (number, len, meta.and_then(|meta| meta.modified().ok()))
            })
            .collect(),
    )
}

/// A run log read from disk, cached by `(id, modified, len)` so repeated views skip re-parsing.
struct CachedDiskRun {
    id: String,
    modified: Option<std::time::SystemTime>,
    len: u64,
    run: Arc<Run>,
}

/// A lightweight run summary read from disk, cached by `(modified, len)` for `GET /api/runs`.
#[derive(Clone)]
struct CachedSummary {
    modified: Option<std::time::SystemTime>,
    len: u64,
    entry: RunIndexEntry,
}

/// How a Planning Mode run ended.
#[derive(Debug)]
pub(crate) struct PlanRunEnd {
    pub(crate) run_id: String,
    pub(crate) ok: bool,
    pub(crate) reply: String,
    pub(crate) error: Option<String>,
    /// The effort it had in effect.
    pub(crate) effort: EffortRan,
}

/// Completion callback invoked once when a Planning Mode read-only run finishes, fails, or stops.
pub(crate) type PlanFinishCallback = Box<dyn FnOnce(PlanRunEnd) + Send + 'static>;

/// Parameters for launching a read-only Planning Mode run via [`Runner::start_plan_run`].
pub(crate) struct PlanRunRequest {
    pub(crate) agent: AgentChoice,
    pub(crate) plan_id: String,
    pub(crate) title: String,
    pub(crate) prompt: String,
    pub(crate) memory: TeamMemory,
    /// The commit the run's worktree is cut from, when the caller chose it
    /// ([`Runner::plan_base`]) to list its files in the prompt; `None` to choose it now.
    pub(crate) fork: Option<String>,
    pub(crate) on_done: PlanFinishCallback,
}

/// Callback asking sibling pooled repositories to evict idle worktrees when disk space is low.
/// Its second argument is asked before each thread is freed, and stops the eviction when it
/// says so ([`Runner::make_room_on_disk`]).
pub(crate) type SpaceReclaimer = Arc<dyn Fn(&Path, &dyn Fn() -> bool) + Send + Sync>;

/// The runs of the open project, and the agent kept between them.
///
/// A poisoned lock of any mutex here is taken as it is, by choice. A change under these locks
/// can set several fields (a send sets the slot's agent, run and chain), so a panic midway can
/// leave them out of step. Treating the lock as poisoned instead would make every later
/// request that touches the project panic too; a run shown out of step is the smaller harm.
pub(crate) struct Runner {
    repo: Arc<Repo>,
    agents: Scanner,
    /// Team memory, which a fresh agent gets when the run asks for it ([`Memory::for_run`]).
    memory: Memory,
    /// Tells the page a run changed.
    notify: Notify,
    /// Tells the page the Hub changed, which shows each item's pipeline
    /// ([`Runner::pipeline_changed`]).
    hub_notify: Notify,
    /// Postil's home folder, `~/.postil`, under which threads' worktrees live
    /// (`thread.rs`); `None` when the home folder is unknown, which refuses every send.
    home: Option<PathBuf>,
    /// Durable global usage ledger (`<config dir>/usage.jsonl`), when configured.
    usage_file: Option<PathBuf>,
    slots: Mutex<Slots>,
    /// Bounded LRU cache of disk-read runs (`Run::read`), validated by `(modified, len)`.
    disk_runs: Mutex<Vec<CachedDiskRun>>,
    /// Per-run lightweight summaries cached by `(modified, len)` for `GET /api/runs`'s `index`.
    index_cache: Mutex<HashMap<String, CachedSummary>>,
    /// The newest log on disk, for [`Runner::view`] before this window has run anything: the
    /// page asks on every change, and a log can be megabytes to read and parse.
    latest_on_disk: Mutex<Option<LatestOnDisk>>,
    /// What this window is doing about each thread's pull request, by thread id
    /// ([`pull::PullWork`]); a lock never held with another.
    pull_work: Mutex<HashMap<String, pull::PullWork>>,
    /// Gives the command that checks the repository's work; none wired reads as none set
    /// ([`Runner::set_check_command`]).
    check_command: Mutex<Option<check::CheckCommand>>,
    /// The checks under way, which end with this runner ([`Runner::close`]).
    checks: Mutex<crate::child::Groups>,
    /// The checks of the engineer's own pipelines under way ([`Runner::check_own_work`]); a lock
    /// held with no other but a check's own.
    own_checks: Mutex<check::OwnChecks>,
    /// How long a check may run (shorter in tests).
    check_limit: Mutex<std::time::Duration>,
    /// Persisted Lane pipelines (`Easy`, `Middle`, `Hard`), keyed by root thread id.
    pipelines: Mutex<HashMap<String, pipeline::PipelineRun>>,
    /// Last `FileStamp` of `pipelines.json` loaded or written by this runner, so saves skip
    /// rereading and fingerprinting 200 pipelines when no other process modified the file.
    pipelines_stamp: Mutex<Option<crate::repo::FileStamp>>,
    /// The stamp `pipelines.json` had when the page's list last took what another window wrote
    /// ([`Runner::follow_pipelines`]).
    pipelines_followed: Mutex<Option<crate::repo::FileStamp>>,
    /// Optional Site-level callback asking sibling pooled repositories to evict idle worktrees
    /// when this repository's volume stays below `room::FLOOR` after exhausting its own.
    space_reclaimer: Mutex<Option<SpaceReclaimer>>,
    /// Optional Site-level callback fired after a PR is merged so Hub cache and linked plans
    /// are pruned immediately.
    pr_merged_callback: Mutex<Option<PrMergedCallback>>,
    /// Optional Site-level callback fired after a draft PR is opened so Hub's PR list updates
    /// immediately.
    pr_opened_callback: Mutex<Option<PrOpenedCallback>>,
    autopilot_ended_callback: Mutex<Option<AutopilotEndedCallback>>,
    autopilot_answered_callback: Mutex<Option<AutopilotEndedCallback>>,
    /// Asked before Autopilot's step of a pipeline it launched is taken; none wired reads as
    /// on ([`Runner::set_autopilot_on_check`]).
    autopilot_on: Mutex<Option<AutopilotOnCheck>>,
    /// Asked before Autopilot opens the pull request of an issue's work; none wired reads as
    /// open.
    issue_closed: Mutex<Option<IssueClosedCheck>>,
    /// Told of each request a run leaves to the engineer, and of a stage stopped as nobody
    /// answered it ([`Runner::request_opened`]).
    request_callback: Mutex<Option<RunRequestCallback>>,
    /// The requests the request callback was told of as asked and not yet as closed, by run
    /// id and request number ([`Runner::request_opened`]).
    asked: Mutex<HashMap<(String, usize), pipeline::Asked>>,
    /// How many answer-wait timers are under way, which tests count.
    #[cfg(test)]
    answer_timers: Arc<std::sync::atomic::AtomicUsize>,
    /// How long a pipeline's stage waits for the engineer's answer before it is stopped
    /// ([`pipeline::ANSWER_WAIT`]; shorter in tests).
    answer_wait: Mutex<Duration>,
    /// How long a pipeline's stage may run (shorter in tests).
    stage_limits: Mutex<StageLimits>,
    /// Asked before Autopilot starts a pipeline's next stage; none wired holds nothing back.
    quota_check: Mutex<Option<QuotaCheck>>,
    /// The gates and decisions the request callback was told of and not yet as closed, by thread
    /// id ([`Runner::tell_where_it_stopped`]). A leaf but for the pipelines, taken under it.
    pipeline_waits: Mutex<HashMap<String, RunRequest>>,
    /// Optional Site-level callback fired after a thread's PR is pushed to or marked ready.
    pr_changed_callback: Mutex<Option<PrChangedCallback>>,
    /// The pipelines file's run ids, each with its pipeline's, as read at the stamp kept with
    /// them ([`Runner::thread_of_pipeline_run`]): a run of no pipeline here is looked up in
    /// the file, and is asked about on every view of its thread.
    pipeline_runs_on_disk: Mutex<Option<pipeline::RunsOnDisk>>,
    /// Why the latest save of the pipelines failed, if it did ([`Runner::pipelines_not_saved`]).
    pipelines_unsaved: Mutex<Option<String>>,
    /// Taken when this process first runs a pipeline here and held while this runner lives,
    /// so other windows read the pipelines it runs as running ([`pipeline::shared_owner_lock`]).
    owner: Mutex<Option<Arc<pipeline::OwnerLock>>>,
    /// `(kind, number)` keys currently in-flight inside `start_pipeline` so concurrent launches
    /// for the same issue/PR cannot race past the duplicate-active check.
    starting_pipelines: Mutex<HashSet<(crate::lane::WorkKind, u64)>>,
    /// Pull requests a review is being posted to from this window: a second post meanwhile,
    /// from another dialog, would post it twice ([`Runner::submit_pr_review`]).
    submitting_reviews: Mutex<HashSet<u64>>,
    /// Pull requests being merged from this window with no thread's own merge: a second merge
    /// meanwhile is refused ([`Runner::merge_listed_pull_request`]).
    merging_pulls: Mutex<HashSet<u64>>,
    /// Per-run completion callbacks for Planning Mode turns & judge critiques, keyed by run id.
    plan_callbacks: Mutex<HashMap<String, PlanFinishCallback>>,
    /// Holds a review's next stage, once, until a test lets it start ([`Runner::hold_next_stage`]):
    /// between a stage's end and the next stage's start is a window no request can otherwise be
    /// timed into.
    #[cfg(test)]
    next_stage_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// Holds the next worktree's making, once, until a test lets it go ([`Runner::hold_making`]): a
    /// checkout takes milliseconds in a test, too short to Stop or end a thread during it
    /// otherwise.
    #[cfg(test)]
    making_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// The threads whose turn that may answer a decision is being taken in
    /// ([`Runner::taking_answer`]). Taken last, with the slots held or without.
    taking_answers: Mutex<HashSet<String>>,
    /// Where the next panic a test asked for comes ([`Runner::panic_next`]).
    #[cfg(test)]
    panic_at: Mutex<Option<&'static str>>,
    /// Holds the next launch for a kept agent, once, before it looks again whether the agent
    /// is there, until a test lets it go ([`Runner::hold_kept_launch`]): the agent may go in
    /// that window, which no request can otherwise be timed into.
    #[cfg(test)]
    kept_gate: Mutex<Option<MergeGate>>,
    /// Holds the next analysis merge, once, once it claimed the run's end, until a test lets it
    /// go ([`Runner::hold_merge`]): a merge takes milliseconds, too short to Stop or close the
    /// project during it otherwise. The sender says the merge got there.
    #[cfg(test)]
    merge_gate: Mutex<Option<MergeGate>>,
    /// The disk bounds a test sets in place of the real ones ([`room::TestDisk`]).
    #[cfg(test)]
    test_disk: Mutex<room::TestDisk>,
}

impl Runner {
    #[expect(
        clippy::too_many_arguments,
        reason = "each is a separate part of the window the runner shares, from one caller \
                  (`Site::open`); a struct to carry them would serve that call alone"
    )]
    pub(crate) fn new(
        repo: Arc<Repo>,
        agents: Scanner,
        memory: Memory,
        signals: Signals,
        home: Option<PathBuf>,
        usage_file: Option<PathBuf>,
    ) -> Arc<Self> {
        if let Some(home) = &home {
            // Finishes deleting the worktrees of threads that ended while the app last ran:
            // a quit can cut a background delete short.
            thread::empty_trash(&thread::trash_for(repo.root(), home));

            // Runs git in each folder no thread names, so off the request thread. An error
            // reading the record shows at the first send.
            let (repo, home) = (Arc::clone(&repo), home.clone());
            let swept = std::thread::Builder::new()
                .name("sweep-worktrees".to_owned())
                .spawn(move || drop(thread::sweep(&repo, &home)));
            // No thread: the folders stay until the next open, which is no harm.
            drop(swept);
        }

        forget_gone_runs_of_notes(&repo);

        let pipelines_file = repo.pipelines_file();
        let (pipelines, pipelines_stamp) = pipeline::load_pipelines_with_stamp(&pipelines_file);

        let untrusted: HashSet<&str> = pipelines
            .values()
            .filter(|pipeline| pipeline.is_untrusted())
            .map(|pipeline| pipeline.id.as_str())
            .collect();
        // One that cannot be written keeps its flag, and its runs are sandboxed all the same
        // ([`Runner::is_untrusted`]).
        drop(thread::mark_untrusted(&repo, &untrusted));

        Arc::new(Self {
            repo,
            agents,
            memory,
            notify: signals.run,
            hub_notify: signals.hub,
            home,
            usage_file,
            slots: Mutex::new(Slots::default()),
            disk_runs: Mutex::new(Vec::new()),
            index_cache: Mutex::new(HashMap::new()),
            latest_on_disk: Mutex::new(None),
            pull_work: Mutex::default(),
            check_command: Mutex::new(None),
            checks: Mutex::default(),
            own_checks: Mutex::default(),
            check_limit: Mutex::new(check::CHECK_LIMIT),
            pipeline_waits: Mutex::new(stage_limits::waits_in(&pipelines)),
            pipelines: Mutex::new(pipelines),
            pipelines_stamp: Mutex::new(pipelines_stamp),
            pipelines_followed: Mutex::new(None),
            space_reclaimer: Mutex::new(None),
            pr_merged_callback: Mutex::new(None),
            pr_opened_callback: Mutex::new(None),
            autopilot_ended_callback: Mutex::new(None),
            autopilot_answered_callback: Mutex::new(None),
            autopilot_on: Mutex::new(None),
            issue_closed: Mutex::new(None),
            request_callback: Mutex::new(None),
            asked: Mutex::new(HashMap::new()),
            #[cfg(test)]
            answer_timers: Arc::default(),
            answer_wait: Mutex::new(pipeline::ANSWER_WAIT),
            stage_limits: Mutex::new(StageLimits::DEFAULT),
            quota_check: Mutex::new(None),
            pr_changed_callback: Mutex::new(None),
            pipeline_runs_on_disk: Mutex::new(None),
            pipelines_unsaved: Mutex::new(None),
            owner: Mutex::new(None),
            starting_pipelines: Mutex::new(HashSet::new()),
            submitting_reviews: Mutex::new(HashSet::new()),
            merging_pulls: Mutex::new(HashSet::new()),
            plan_callbacks: Mutex::new(HashMap::new()),
            #[cfg(test)]
            next_stage_gate: Mutex::new(None),
            #[cfg(test)]
            making_gate: Mutex::new(None),
            taking_answers: Mutex::new(HashSet::new()),
            #[cfg(test)]
            panic_at: Mutex::new(None),
            #[cfg(test)]
            kept_gate: Mutex::new(None),
            #[cfg(test)]
            merge_gate: Mutex::new(None),
            #[cfg(test)]
            test_disk: Mutex::default(),
        })
    }

    /// Wires a Site-level callback invoked when this repository exhausts its own idle worktrees
    /// while the shared volume is still below `room::FLOOR`.
    pub(crate) fn set_space_reclaimer(&self, reclaimer: SpaceReclaimer) {
        *lock(&self.space_reclaimer) = Some(reclaimer);
    }

    /// Wires a Site-level callback invoked after a PR merges so Site can prune the Hub cache
    /// and retire linked planning sessions immediately.
    pub(crate) fn set_pr_merged_callback(&self, cb: PrMergedCallback) {
        *lock(&self.pr_merged_callback) = Some(cb);
    }

    /// Wires a Site-level callback invoked after a draft PR is opened so Site can immediately
    /// update the Hub PR list and trigger a background refresh.
    pub(crate) fn set_pr_opened_callback(&self, cb: PrOpenedCallback) {
        *lock(&self.pr_opened_callback) = Some(cb);
    }

    /// Wires the callback told what came of Autopilot's step for a pipeline it launched
    /// (`Runner::take_autopilot_step`), which Autopilot's history records.
    /// A step this Postil found cut short when it loaded the pipelines is told at once: the
    /// history records it once, however often this is wired.
    pub(crate) fn set_autopilot_ended_callback(&self, cb: AutopilotEndedCallback) {
        let interrupted: Vec<pipeline::PipelineRun> = lock(&self.pipelines)
            .values()
            .filter(|p| pipeline::step_interrupted(p))
            .cloned()
            .collect();
        for ended in &interrupted {
            cb(self.repo.root(), ended);
        }
        *lock(&self.autopilot_ended_callback) = Some(cb);
    }

    /// Wires the callback told of a pipeline whose question of Autopilot's the engineer answered
    /// (`Runner::answer_autopilot`), which closes its entry in the Activity bell.
    pub(crate) fn set_autopilot_answered_callback(&self, cb: AutopilotEndedCallback) {
        *lock(&self.autopilot_answered_callback) = Some(cb);
    }

    /// Wires what says whether Autopilot is on: a pipeline it launched that completes while it
    /// is off has its step left to the engineer (`Runner::take_autopilot_step`).
    pub(crate) fn set_autopilot_on_check(&self, check: AutopilotOnCheck) {
        *lock(&self.autopilot_on) = Some(check);
    }

    /// Wires what says whether an issue was closed on GitHub: Autopilot opens no pull request for
    /// one that was.
    pub(crate) fn set_issue_closed_check(&self, check: IssueClosedCheck) {
        *lock(&self.issue_closed) = Some(check);
    }

    /// Wires the callback told of each request a run leaves to the engineer, of its closing,
    /// and of a stage stopped as nobody answered it ([`Runner::request_opened`]).
    pub(crate) fn set_request_callback(&self, cb: RunRequestCallback) {
        *lock(&self.request_callback) = Some(cb);
    }

    /// Makes a pipeline's stage wait `wait` for the engineer's answer, from its next request
    /// on, in place of [`pipeline::ANSWER_WAIT`].
    #[cfg(test)]
    pub(crate) fn set_answer_wait(&self, wait: Duration) {
        *lock(&self.answer_wait) = wait;
    }

    /// Holds a pipeline's stages to `limits`, from the next to start on.
    #[cfg(test)]
    pub(crate) fn set_stage_limits(&self, limits: StageLimits) {
        *lock(&self.stage_limits) = limits;
    }

    /// Wires what says that an agent is over the quota limit, asked before Autopilot starts a
    /// pipeline's next stage ([`Runner::over_quota`]).
    pub(crate) fn set_quota_check(&self, check: QuotaCheck) {
        *lock(&self.quota_check) = Some(check);
    }

    /// What the wired quota check says of `agent`; `None` with none wired.
    #[cfg(test)]
    pub(crate) fn quota_says(&self, agent: &str) -> Option<String> {
        let check = lock(&self.quota_check).clone()?;

        check(agent)
    }

    /// How many answer-wait timers are under way ([`Runner::request_opened`]).
    #[cfg(test)]
    pub(crate) fn answer_timers(&self) -> usize {
        self.answer_timers.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Wires a Site-level callback invoked after a thread's PR is pushed to or marked ready.
    pub(crate) fn set_pr_changed_callback(&self, cb: PrChangedCallback) {
        *lock(&self.pr_changed_callback) = Some(cb);
    }

    /// Notifies Site (if wired) that GitHub took `change` of the pull request at `url`.
    pub(super) fn notify_pr_changed(&self, url: &str, change: PrChange<'_>) {
        let cb = lock(&self.pr_changed_callback).clone();
        if let Some(cb) = cb {
            cb(self.repo.root(), url, change);
        }
    }

    /// Notifies Site (if wired) that `opened` was just created in this repository.
    pub(super) fn notify_pr_opened(&self, opened: pull::OpenedPullRequest) {
        let cb = lock(&self.pr_opened_callback).clone();
        if let Some(cb) = cb {
            cb(self.repo.root(), opened);
        }
    }

    /// Notifies Site (if wired) that `merged` merged in this repo. Returns `true` if a callback
    /// was registered and invoked.
    pub(super) fn notify_pr_merged(&self, merged: &MergedPull<'_>) -> bool {
        let Some(cb) = lock(&self.pr_merged_callback).clone() else {
            return false;
        };
        cb(self.repo.root(), merged);

        true
    }

    /// The prompt the notes `ids` make, as the agent will receive it: its text and the files
    /// linked after it, with the line about team memory when `memory` is on and Ready, and the
    /// agent's implementation skill directive when `agent` has one.
    ///
    /// # Errors
    ///
    /// As [`notes::prompt`].
    pub(crate) fn preview(
        &self,
        ids: &[String],
        memory: TeamMemory,
        agent: Option<&str>,
    ) -> Result<Prompt> {
        // A preview never waits for the team's taste: it is asked again at every note ticked,
        // on one of the page's few request threads. The Send that follows waits for it.
        let guidance = self.guidance_with(
            standards::Role::Implement,
            false,
            memory,
            Memory::kept_taste,
        );

        self.notes_prompt(ids, memory, &guidance, agent)
    }

    /// The prompt of [`Runner::preview`], with the `guidance` its caller asked for.
    fn notes_prompt(
        &self,
        ids: &[String],
        memory: TeamMemory,
        guidance: &standards::RepoGuidance,
        agent: Option<&str>,
    ) -> Result<Prompt> {
        let mut prompt = notes::prompt(&self.repo, ids, self.prompt_memory(memory), guidance)?;
        if let Some(agent) = agent {
            prompt.text = skills::apply_to_prompt(
                &prompt.text,
                agent,
                SkillTask::Implement,
                SkillAccess::ReadWrite,
                None,
            );
        }

        Ok(prompt)
    }

    /// The repository's guidance for a prompt of `role`: what [`standards::RepoGuidance::discover`]
    /// finds, only its trusted inline rules in a checkout of `others_code`
    /// ([`Runner::holds_others_code`]), and the team's coding taste for the repository's
    /// languages when `role` weighs it, `memory` is on (or auto) and hippius-mem is Ready
    /// ([`Memory::taste`], which never waits for a check and fails open).
    pub(crate) fn guidance(
        &self,
        role: standards::Role,
        others_code: bool,
        memory: TeamMemory,
    ) -> standards::RepoGuidance {
        self.guidance_with(role, others_code, memory, Memory::taste)
    }

    /// As [`Runner::guidance`], with the taste asked of `ask`: [`Memory::taste`], which waits
    /// for it, or [`Memory::kept_taste`], which does not.
    fn guidance_with(
        &self,
        role: standards::Role,
        others_code: bool,
        memory: TeamMemory,
        ask: fn(&Memory, &Path, &[&str]) -> Option<String>,
    ) -> standards::RepoGuidance {
        let root = self.repo.root();
        let mut guidance = standards::RepoGuidance::discover(root);
        if others_code {
            guidance = guidance.without_worktree_docs();
        }

        // Ready first: the languages are not looked for when no taste can be asked.
        if !role.weighs_taste() || !memory.enabled() || !self.memory.is_ready() {
            return guidance;
        }

        let taste = ask(&self.memory, root, &standards::taste_samples(root));

        guidance.with_team_taste(taste)
    }

    /// Whether a prompt of notes has the line about team memory: when `memory` is on (or auto)
    /// and hippius-mem is Ready now. Never waits for a check ([`Memory::is_ready`]).
    fn prompt_memory(&self, memory: TeamMemory) -> TeamMemory {
        if memory.enabled() && self.memory.is_ready() {
            TeamMemory::On
        } else {
            TeamMemory::Off
        }
    }

    /// Starts a run: sends the notes `ids` to a fresh `agent`, in a new thread (docs/design.md,
    /// "Worktrees"). The thread's record is written, and its branch starts at the commit
    /// `HEAD` names now; its worktree is made on the agent's start thread, before the agent
    /// starts there. Returns at once, except while another window holds `runs/active.lock`,
    /// when it waits up to `LOCK_PATIENCE` for it, and when the count of live runs is at the
    /// cap, when it waits up to `LOCK_PATIENCE` more for one to end, neither under
    /// the runner's lock, before it refuses. The run reports its progress through its log.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when a run of this window under way carries one of the notes; as
    /// [`Run::create`]: [`Error::TooManyRuns`] while the most runs a repository may have are
    /// live, and [`Error::RunElsewhere`] while another window holds `runs/active.lock`; as
    /// [`notes::prompt`]; [`Error::NoCommit`] in a repository with no commit; and the errors
    /// of [`thread::plan`] and [`thread::add`], which fail the run.
    pub(crate) fn send(
        self: &Arc<Self>,
        agent: AgentChoice,
        ids: &[String],
        memory: TeamMemory,
    ) -> Result<()> {
        // Fast pre-check before disk/git I/O, then drop `slots` so other threads do not stall.
        self.slots().refuse_carried(ids)?;

        let guidance = self.guidance(standards::Role::Implement, false, memory);
        let prompt = self.notes_prompt(ids, memory, &guidance, Some(&agent.name))?;

        let fork = self.repo.head()?.ok_or(Error::NoCommit)?;
        let title = notes::body(&self.repo, &ids[0])?;
        let slots = self.slots();
        // A note is marked sent only once its agent takes the turn, so until then it reads as
        // open: re-check under the lock so a concurrent send cannot put it in two threads at once.
        slots.refuse_carried(ids)?;

        let place = Place::New {
            fork,
            title,
            mode: Mode::Work,
        };
        let new = NewRun {
            skill_task: Some((SkillTask::Implement, SkillAccess::ReadWrite)),
            reserve_notes: ids.to_vec(),
            ..NewRun::new(agent, memory, Origin::Notes, place)
        };

        let content = Content {
            notes: ids.to_vec(),
            prompt,
        };

        self.launch(slots, new, |_| Ok(content))
    }

    /// Asks the question `new` of a fresh `agent`, read-only, in a new thread of its own that
    /// only reads (docs/review-assist.md, "Ask without changing"), and returns every note, the
    /// ask last. The ask is saved as a note, sent in the run made for it, only once that run has
    /// its place, under the lock that counts the live runs (`Run::create`), so a refused ask
    /// leaves nothing behind (decided 2026-11-26), and an ask whose run fails before its agent
    /// takes the turn shows that run's failure. Waits for locks as [`Runner::send`] does, and
    /// for `review.lock` under them (module docs, "Threads and locks").
    ///
    /// # Errors
    ///
    /// [`Error::NoCommit`] in a repository with no commit; [`Error::NoHome`]; as
    /// [`thread::all`] for a record that cannot be read; as [`notes::check_new`] for the
    /// question; and as [`Runner::send`]: [`Error::TooManyRuns`], [`Error::RunElsewhere`], and
    /// the errors that fail the run. Only those after its run is made leave the note, with
    /// that failed run; one that leaves no run (its log cannot be begun) removes it again.
    pub(crate) fn ask(
        self: &Arc<Self>,
        agent: AgentChoice,
        new: NewNote,
        memory: TeamMemory,
    ) -> Result<Review> {
        let fork = self.repo.head()?.ok_or(Error::NoCommit)?;

        // Checked before the note is saved, where `thread::plan` and `thread::add` would fail
        // the run only after it.
        self.refuse_without_threads()?;

        let checked = notes::check_new(&self.repo, new)?;
        let title = checked.body().to_owned();
        let place = Place::New {
            fork,
            title,
            mode: Mode::Read,
        };
        let profile = PromptProfile::of(&agent.name);
        let new = NewRun::new(agent, memory, Origin::Notes, place);

        let mut saved = None;
        let launched = self.launch(self.slots(), new, |run| {
            let ask = notes::save_ask(&self.repo, checked, run, profile)?;
            saved = Some((ask.id.clone(), run.to_owned(), ask.review));
            Ok(Content {
                notes: vec![ask.id],
                prompt: ask.prompt,
            })
        });
        if let Err(error) = launched {
            // Saved, and then its run's log could not be begun (a full disk): no run holds the
            // ask, and its number goes to the next run, which the ask would show as its own.
            // It goes, as one refused before it was saved does.
            if let Some((id, run, _)) = &saved
                && !log_file(&self.repo.runs_dir(), run).exists()
            {
                drop(notes::delete(&self.repo, id));
            }

            return Err(error);
        }

        let (_, _, review) =
            saved.expect("launch succeeded, so Run::create called the content closure");

        Ok(review)
    }

    /// Refuses a run in a new thread where none can be made: with no home folder for its
    /// worktree, or a record that cannot be read. [`thread::plan`] and [`thread::add`] would
    /// fail the run only once its log exists.
    fn refuse_without_threads(&self) -> Result<()> {
        self.home.as_deref().ok_or(Error::NoHome)?;
        thread::all(&self.repo)?;

        Ok(())
    }

    /// Launches a strictly read-only Planning Mode turn or Plan Judge critique in a temporary
    /// worktree for this repository, invoking `on_done` once when the run completes, fails, or is
    /// cancelled.
    ///
    /// # Errors
    ///
    /// [`Error::NoCommit`], [`Error::NoHome`], or errors from launching the agent.
    pub(crate) fn start_plan_run(self: &Arc<Self>, req: PlanRunRequest) -> Result<String> {
        let fork = match req.fork {
            Some(fork) => fork,
            None => self.plan_fork()?,
        };

        self.refuse_without_threads()?;

        let place = Place::New {
            fork,
            title: req.title,
            mode: Mode::Read,
        };
        let new = NewRun {
            stage_read_only: true,
            ..NewRun::new(req.agent, req.memory, Origin::Plan(req.plan_id), place)
        };
        let mut run_id = String::new();
        let mut callback = Some(req.on_done);
        let launched = self.launch(self.slots(), new, |id| {
            id.clone_into(&mut run_id);
            if let Some(cb) = callback.take() {
                lock(&self.plan_callbacks).insert(id.to_owned(), cb);
            }
            Ok(Content::text(req.prompt))
        });
        if let Err(error) = launched {
            if !run_id.is_empty() {
                lock(&self.plan_callbacks).remove(&run_id);
            }

            return Err(error);
        }

        Ok(run_id)
    }

    /// The commit a plan's run is cut from ([`Repo::newest_base`]).
    fn plan_fork(&self) -> Result<String> {
        self.repo
            .newest_base(&self.agents.wait())?
            .ok_or(Error::NoCommit)
    }

    /// The commit a plan's run is cut from and the files it holds, in order: what the planner
    /// finds in its worktree. The checkout's own list has the files not committed yet, which
    /// the worktree lacks, and still has the ones deleted there. That list all the same when
    /// the commit's cannot be read: the prompt is no reason to refuse the run.
    ///
    /// # Errors
    ///
    /// [`Error::NoCommit`] in a repository with no commit, and as [`Repo::newest_base`].
    pub(crate) fn plan_base(&self) -> Result<(String, Vec<String>)> {
        let fork = self.plan_fork()?;
        let files = match self.repo.files_at(&fork) {
            Ok(held) => {
                let mut files: Vec<String> = held.iter().cloned().collect();
                files.sort_unstable();
                files
            }
            Err(_) => self.repo.files().unwrap_or_default(),
        };
        Ok((fork, files))
    }

    /// Live streaming `(reply, activity)` for an active Planning Mode run, if running here.
    pub(crate) fn plan_run_live(&self, run_id: &str) -> Option<(String, String)> {
        let slots = self.slots();
        let slot = slots.by_thread.values().find(|slot| {
            slot.run
                .as_ref()
                .is_some_and(|r| r.state().header.id == run_id)
        })?;
        let run = slot.run.as_ref()?;
        let state = run.state();
        if !state.live() {
            return None;
        }

        let reply = state.reply();
        let activity = state.latest_activity().unwrap_or_else(|| {
            if slot.making {
                "Preparing read-only workspace…".to_owned()
            } else if !state.started {
                "Starting agent…".to_owned()
            } else {
                "Exploring codebase…".to_owned()
            }
        });

        Some((reply, activity))
    }

    /// The repository this runner works on (reused by Planning Mode to avoid extra `Repo::open`).
    pub(crate) fn repo(&self) -> &Arc<Repo> {
        &self.repo
    }

    /// Invokes any registered Planning Mode completion callback once a planning run stops being
    /// live. Safe to call multiple times: the callback map entry is removed on first invocation.
    /// Success is derived directly from [`RunState`] so concurrent callers (`start`, `cancel`,
    /// `close`, `on_event`) can never turn a clean turn completion into a false failure.
    pub(super) fn finish_plan_run(&self, run: &Run) {
        let end = {
            let state = run.state();
            if state.header.plan.is_none() || state.live() {
                return;
            }

            let reply = state.reply();
            let mut err = state.failure_reason();
            let mut ok = state.status() == log::Status::Ended && err.is_none();
            if ok
                && reply.trim().is_empty()
                && let Some(denied) = state
                    .last_denied_permission()
                    .filter(|d| d.after_last_message)
            {
                ok = false;
                err = Some(format!(
                    "The agent ended without replying after {}. Click Retry or switch models.",
                    denied.describe(true)
                ));
            }

            PlanRunEnd {
                run_id: state.header.id.clone(),
                ok,
                reply,
                error: err,
                effort: state.effort.clone(),
            }
        };
        let cb = lock(&self.plan_callbacks).remove(&end.run_id);
        if let Some(cb) = cb {
            cb(end);
        }
    }

    /// Whether an analysis run of this window is under way, or its worktree is being made.
    /// Takes the slots' lock for the look only.
    pub(crate) fn analyzing(&self) -> bool {
        self.slots().analyzing()
    }

    /// Starts an analysis run of `agent`, read-only in a new thread of its own that ends with
    /// the run (docs/review-assist.md, "An analysis run"), as `job` asks, and returns the run's
    /// id; or, for an Update of every diagram with nothing to send while the checkout moved
    /// to another history ([`Plan::MoveChecked`]), moves `checked` there and returns `None`. Its
    /// reply is merged into the analysis as its turn ends well ([`finish_analysis`]). An Update
    /// of every diagram moves `checked` to the run's fork as it starts, under
    /// `runs/active.lock` ([`analysis::move_checked`]). Waits for the agent scan, once per app,
    /// and for locks as [`Runner::send`] does. Reads the analysis, and for an update the file
    /// list and the record ([`analysis::plan`]).
    ///
    /// # Errors
    ///
    /// [`Error::AnalysisRefused`] when `agent` is not installed, or an analysis of this window
    /// is under way, both before a thread is made; [`Error::NoCommit`]; [`Error::NoHome`]; as
    /// [`thread::all`] and [`analysis::plan`]; and as [`Runner::send`]:
    /// [`Error::TooManyRuns`], [`Error::RunElsewhere`], and the errors that fail the run.
    pub(crate) fn analyze(
        self: &Arc<Self>,
        agent: AgentChoice,
        job: AnalysisJob,
        memory: TeamMemory,
    ) -> Result<Option<String>> {
        self.analysis_ready(&agent)?;

        let fork = CommitId::of_head(&self.repo)?.ok_or(Error::NoCommit)?;

        self.refuse_without_threads()?;

        let (planned, moves_checked) = match analysis::plan(&self.repo, job)? {
            Plan::Run {
                planned,
                moves_checked,
            } => (planned, moves_checked),
            Plan::MoveChecked(head) => {
                drop(analysis::move_checked(&self.repo, &head)?);

                return Ok(None);
            }
        };

        let mut id = None;
        let mut moved = analysis::CheckedMove::Unchanged;
        let started = self.start_analysis(agent, memory, &fork, planned, |run| {
            if moves_checked {
                moved = analysis::move_checked(&self.repo, &fork)?;
            }
            id = Some(run.to_owned());
            Ok(())
        });
        if let Err(error) = started {
            if let analysis::CheckedMove::Moved { previous } = moved {
                analysis::revert_checked(&self.repo, &fork, previous.as_ref());
            }

            return Err(error);
        }

        Ok(Some(id.expect(
            "start_analysis succeeded, so it called the opening closure",
        )))
    }

    /// Starts the forced update `planned` (docs/review-assist-plan.md, 8.7) of `agent`, as
    /// [`Runner::analyze`] starts an analysis, when it can claim `checked` from `expected` to
    /// `head` ([`analysis::claim_check`]): under `runs/active.lock`, once the cap
    /// of 3 live runs is checked and before the run's log exists, so a refused start leaves
    /// `checked` as it was, and of two windows only the first starts a run.
    ///
    /// # Errors
    ///
    /// Those of [`Runner::analyze`] other than the reasons it reports in
    /// [`StartedUpdate::Blocked`]: an Analyzer that is not installed, an analysis of this
    /// window under way, no home folder, a worktree path with a colon, the cap of 3, another
    /// window's lock.
    #[expect(
        clippy::too_many_arguments,
        reason = "the Analyzer and its team memory, then the claim and the run it starts: \
                  each a value the caller has apart, none of them a group elsewhere"
    )]
    pub(crate) fn analyze_checked(
        self: &Arc<Self>,
        agent: AgentChoice,
        memory: TeamMemory,
        expected: Option<&CommitId>,
        head: &CommitId,
        planned: Planned,
    ) -> Result<StartedUpdate> {
        let blocked = |error: &Error| Ok(StartedUpdate::Blocked(error_chain(error)));

        // Before the claim, which they would otherwise fail only after: the thread's place
        // is planned once the run has its number (`Runner::place`).
        let ready = self
            .analysis_ready(&agent)
            .and_then(|()| thread::all(&self.repo))
            .and_then(|_| {
                let home = self.home.as_deref();
                thread::plan(&self.repo, home, "R1", head.as_str(), &planned.title)
            });
        match ready {
            Ok(_) => {}
            Err(
                error @ (Error::AnalysisRefused(_) | Error::NoHome | Error::ColonInPath { .. }),
            ) => return blocked(&error),
            Err(error) => return Err(error),
        }

        let mut lost = false;
        let mut claimed = false;
        let mut id = None;
        let started = self.start_analysis(agent, memory, head, planned, |run| {
            if !analysis::claim_check(&self.repo, expected, head)? {
                lost = true;

                return Err(Error::AnalysisRefused(
                    "another window started this update".to_owned(),
                ));
            }

            claimed = true;
            id = Some(run.to_owned());

            Ok(())
        });
        if started.is_err() && claimed {
            analysis::revert_checked(&self.repo, head, expected);
        }

        match started {
            Ok(()) => Ok(StartedUpdate::Started {
                run: id.expect("start_analysis succeeded, so it called the opening closure"),
                commit: head.short().to_owned(),
            }),
            Err(_) if lost => Ok(StartedUpdate::AlreadyChecked),
            Err(error @ Error::AnalysisRefused(_)) => blocked(&error),
            // Another window's start causes these too: when it claimed `checked`, the update
            // is under way there.
            Err(error @ (Error::TooManyRuns { .. } | Error::RunElsewhere)) => {
                if analysis::is_checked_at(&self.repo, head)? {
                    Ok(StartedUpdate::AlreadyChecked)
                } else {
                    blocked(&error)
                }
            }
            Err(error) => Err(error),
        }
    }

    /// Refuses an analysis run of `agent` before its plan: an Analyzer that is not installed
    /// would fail only on the start thread, after the thread is made; an analysis of this window
    /// under way has not written the analysis the plan reads (an update would be refused as
    /// having nothing to update), and the plan runs git for an update. Checked again under the
    /// slots' lock ([`Runner::start_analysis`]), which a run may have taken since.
    ///
    /// # Errors
    ///
    /// [`Error::AnalysisRefused`] saying which.
    fn analysis_ready(&self, agent: &AgentChoice) -> Result<()> {
        if !agents::is_installed(agent, &self.agents.wait()) {
            return Err(Error::AnalysisRefused(format!(
                "{} is not installed: install it, or choose another Analyzer in Settings",
                agent.name
            )));
        }
        if self.analyzing() {
            return Err(analysis_under_way());
        }
        Ok(())
    }

    /// Launches the analysis run `planned` of `agent`, with team memory as `memory` says, in a
    /// new read-only thread at commit `fork`, its prompt ending with the rule that nothing is
    /// changed ([`notes::ask_rules`]), calling `opening` with the run's id under
    /// `runs/active.lock` before its log exists ([`Run::create`]): an error there
    /// starts nothing.
    ///
    /// # Errors
    ///
    /// [`Error::AnalysisRefused`] when an analysis of this window is under way; the error of
    /// `opening`; and as [`Runner::launch`].
    #[expect(
        clippy::too_many_arguments,
        reason = "the two callers differ in the fork and the opening only: a struct of the \
                  rest would be built once at each call and taken apart at once"
    )]
    fn start_analysis(
        self: &Arc<Self>,
        agent: AgentChoice,
        memory: TeamMemory,
        fork: &CommitId,
        planned: Planned,
        opening: impl FnOnce(&str) -> Result<()>,
    ) -> Result<()> {
        let Planned {
            run,
            title,
            mut prompt,
        } = planned;
        prompt.push_str(&notes::ask_rules(PromptProfile::of(&agent.name)));

        let slots = self.slots();
        if slots.analyzing() {
            return Err(analysis_under_way());
        }

        let place = Place::New {
            fork: fork.as_str().to_owned(),
            title,
            mode: Mode::Read,
        };
        let new = NewRun::new(agent, memory, Origin::Analysis(run), place);

        self.launch(slots, new, |run| {
            opening(run)?;
            Ok(Content::text(prompt))
        })
    }

    /// The thread `id`, open with its worktree on disk, or evicted, whose run makes it again.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when the record has no such thread (it was forgotten), the
    /// thread ended, or the worktree of an open one is gone; [`Error::NotAWorktree`] when the
    /// record puts it where Postil puts no worktree; [`Error::NoHome`]; as [`thread::find`].
    fn open_thread(&self, id: &str) -> Result<Thread> {
        self.open_thread_with_repo(id, false)
            .map(|(thread, _)| thread)
    }

    /// As [`Runner::open_thread`], also returning the already-opened worktree `Repo` when the
    /// worktree is present so callers can reuse it without repeating `thread::open`.
    ///
    /// `locked` says the caller holds the thread's lock ([`Runner::place`]). Only then is a
    /// thread marked evicted whose worktree is still there marked open again in the record: an
    /// eviction marks the thread, then checks and moves its worktree, all under that lock
    /// ([`Runner::evict`]), and a request that marked it open in between, with no lock, would
    /// leave an open thread with no worktree, which no run can start in. Without the lock such
    /// a thread is only reported as open, and the run's launch reads it again under the lock.
    fn open_thread_with_repo(&self, id: &str, locked: bool) -> Result<(Thread, Option<Repo>)> {
        let mut thread = thread::find(&self.repo, id)?.ok_or_else(|| {
            Error::BadRequest(format!(
                "{id} has no thread in the record any more: send its notes again"
            ))
        })?;
        let ended = match thread.state {
            State::Evicted => None,
            State::Open if thread.path.is_dir() => None,
            State::Open => {
                let again = match thread.mode {
                    Mode::Work => "send its notes again",
                    Mode::Read => "ask the question again",
                };

                return Err(Error::BadRequest(format!(
                    "the worktree of {id}'s thread is gone ({}): discard the thread, and \
                     {again}",
                    thread.path.display()
                )));
            }
            State::Applied => Some("applied"),
            State::Discarded => Some("discarded"),
        };
        if let Some(ended) = ended {
            // An ask's thread ends when its note is resolved: a new question is a new ask.
            let again = match thread.mode {
                Mode::Work => "send its notes again to work on them",
                Mode::Read => "ask again to go on",
            };

            return Err(Error::BadRequest(format!(
                "{id}'s thread was {ended}: {again}"
            )));
        }

        let home = self.home.as_deref().ok_or(Error::NoHome)?;
        let evicted = thread.state == State::Evicted;
        if evicted {
            // Made again where Postil puts worktrees: checked before it is made.
            thread::check_place(&self.repo, home, &thread)?;
            if !thread.path.is_dir() {
                return Ok((thread, None));
            }
        }

        // The record is a file a hand edit can point anywhere: a commit, an agent and a
        // proposer's undo go only into a worktree of Postil's ([`thread::open`]).
        let repo = thread::open(&self.repo, home, &thread)?;
        if evicted {
            // An eviction, or a remake, cut short with the worktree still there
            // ([`Runner::evict`]): taken back as it is, now it is known to be Postil's.
            if locked {
                thread::update(&self.repo, id, |stored| {
                    if stored.state == State::Evicted {
                        stored.state = State::Open;
                    }
                })?;
            }

            thread.state = State::Open;
        }

        Ok((thread, Some(repo)))
    }

    /// Sends `text`, the engineer's follow-up to run `of`, to `agent` as a new run that
    /// follows it (docs/design.md, "Follow-ups"), at the effort `of` asked for, whatever the
    /// settings now say. After a stage that only read it is another job, the building, and
    /// `agent`'s effort holds.
    ///
    /// # Errors
    ///
    /// As [`Runner::follow_up_at`].
    pub(crate) fn follow_up(
        self: &Arc<Self>,
        of: &str,
        agent: AgentChoice,
        text: &str,
        memory: TeamMemory,
    ) -> Result<()> {
        self.follow_up_at(of, (agent, FollowEffort::Followed), text, memory)
    }

    /// Sends `text` to `agent` as a new run that follows run `of`; `effort` says at which
    /// effort a fresh agent starts, while one that goes on in the same conversation keeps the
    /// effort that has. It goes to the same conversation when the
    /// kept agent is `agent` and ran `of`, this window's latest run. Otherwise a fresh agent
    /// gets the thread's earlier prompts and replies before the text. On a pipeline's thread
    /// it is told the pipeline ([`Runner::pipeline_so_far`]) in place of the stage `of` names,
    /// and a stage that only read is never gone on with. The run carries `of`'s
    /// notes, so it goes with them, and marks none sent. A thread does not fork: `of` must be
    /// its latest run, or a stage of its pipeline, which stands for its latest turn
    /// ([`Runner::turn_to_follow`]). Reads the log of every run in the thread and the header of
    /// every newer run, and takes a snapshot and may wait for a lock as [`Runner::send`] does.
    ///
    /// # Errors
    ///
    /// [`Error::TurnRunning`] while a run of this thread is under way in this window, and
    /// [`Error::RunElsewhere`] while another window's is; [`Error::BadRequest`] for a blank
    /// text, a run that is a review, an analysis or a memory draft, or a run another run
    /// already follows; [`Error::PipelineConflict`] on the thread of a pipeline that runs or
    /// waits at its Plan Gate; as
    /// [`Runner::view_of`] for `of` and the runs it follows, and [`Error::NoSuchRun`] when one
    /// follows a run that is not older; [`Error::ReadRun`] when the runs directory cannot be
    /// listed; [`Error::WriteRun`] when the run log cannot be created; and as
    /// [`Runner::open_thread`] for the thread, and [`Runner::launch`].
    fn follow_up_at(
        self: &Arc<Self>,
        of: &str,
        (agent, effort): (AgentChoice, FollowEffort),
        text: &str,
        memory: TeamMemory,
    ) -> Result<()> {
        let text = text.trim();
        if text.is_empty() {
            return Err(Error::BadRequest("the follow-up has no text".to_owned()));
        }

        let named = of;
        let turn = self.turn_to_follow(named)?;
        let of = turn.as_str();
        let thread = self.thread(of)?;
        let followed = thread
            .last()
            .expect("a thread holds at least the run it ends with");
        let notes = followed_notes(of, followed)?;

        // Two follow-ups of one run would make two threads that each leave the other out.
        self.refuse_if_followed(of, "follow up")?;

        let raw_first = thread[0].state().header.id.clone();
        let first = self.thread_of_first_run(raw_first.clone());
        let pipeline = self.pipeline_followed_up(&first)?;

        let words = self.words_about(text, (named, of), pipeline.as_ref());

        // Refused here, before a run log is made, when the thread is not open; `launch` reads
        // it again under the thread's lock.
        let record = self.open_thread(&first)?;
        let evicted = record.state == State::Evicted;

        // A stage of a pipeline that only read (a reviewer, a planner, a judge that rules and
        // fixes nothing) in a thread that works: its agent was told to change nothing, and is
        // still there when its stage was the pipeline's last (the reviewers found nothing, so
        // the judge that fixes was skipped). A follow-up asks for work, so it never goes on in
        // that conversation: a fresh agent starts, told what the pipeline did.
        let told_to_change_nothing = record.mode == Mode::Work && followed.state().header.read_only;
        let refused = self.keeps_refused_opencode(&first, evicted, followed);
        let keeps = |slots: &Slots| {
            kept_agent(slots, &first, evicted, followed)
                .filter(|_| !told_to_change_nothing && !refused)
        };

        // What a fresh agent is told of the pipeline reads run logs and asks git, so it is
        // never made under the slots' lock, and not at all for a follow-up that goes on in a
        // kept conversation: whether one is kept is asked first, and again under the lock the
        // launch takes.
        let so_far = || {
            pipeline
                .as_ref()
                .filter(|_| record.mode == Mode::Work)
                .and_then(|pipeline| self.pipeline_so_far(pipeline, &record, &raw_first))
        };

        let reopenable = self
            .session_to_reopen(&record, followed, &agent, memory)
            .filter(|_| resume::may_reopen(told_to_change_nothing, pipeline.as_ref(), of));

        let kept_before = keeps(&self.slots()).is_some();
        // Whether a review ran since the author's last turn, read from the run logs before
        // the slots' lock as the pipeline is, for a kept author (one run from another window
        // too) and a reopened session alike: its judge may have changed files the author
        // remembers otherwise.
        let reviewed_since = record.mode == Mode::Work
            && (kept_before || reopenable.is_some())
            && self.reviewed_since(&thread, of);

        // A fresh agent is told the pipeline: one starts when no agent is kept, and when a
        // reopen falls back.
        let mut told = (!kept_before || reopenable.is_some()).then(&so_far);
        let mut slots = self.slots();
        let kept = keeps(&slots);
        // The kept agent went between the two looks: the fresh one is told the pipeline too.
        if kept.is_none() && told.is_none() {
            drop(slots);
            told = Some(so_far());
            slots = self.slots();
        }

        let pipeline = told.flatten();

        // No kept agent, or one that goes before the launch reaches it: the thread's session
        // may still be reopened by a new process of the same agent (`run/resume.rs`).
        let same_conversation = kept.is_some() || reopenable.is_some();
        let reviewed = reviewed_since || kept.as_ref().is_some_and(|kept| kept.reviewed);
        let fresh = |mode| Prompt {
            text: fresh_follow_up(
                &thread,
                &words,
                mode,
                pipeline.as_deref(),
                PromptProfile::of(&agent.name),
            ),
            files: thread_files(&thread, mode),
        };
        let prompt = if same_conversation {
            same_conversation_prompt(&words, record.mode, reviewed)
        } else {
            fresh(record.mode)
        };

        let reopen = reopenable.map(|session| {
            Box::new(ReopenFrom {
                session,
                fresh: fresh(record.mode),
            })
        });
        let conversation = match (&kept, reopen) {
            (Some(_), reopen) => Conversation::Kept(reopen),
            (None, Some(from)) => Conversation::Reopen(from),
            (None, None) => Conversation::Fresh,
        };

        let followed_effort =
            same_conversation || (effort == FollowEffort::Followed && !told_to_change_nothing);
        let agent = match kept {
            Some(kept) => kept.choice,
            None if followed_effort => AgentChoice {
                effort: followed.state().header.effort.clone(),
                ..agent
            },
            None => agent,
        };
        let origin = Origin::FollowUp(FollowUp {
            of: of.to_owned(),
            text: text.to_owned(),
        });
        let new = NewRun {
            conversation,
            untrusted_checkout: self.is_untrusted(&record),
            ..NewRun::new(agent, memory, origin, Place::Open(Box::new(record)))
        };

        self.launch(slots, new, |_| {
            self.refuse_if_followed(of, "follow up")?;

            Ok(Content { notes, prompt })
        })
    }

    /// Whether the agent thread `first` keeps from `followed` is an OpenCode that would be
    /// refused in its folder now: a plugin written into the worktree since it started may load
    /// at its next prompt, so it gets none, and the start of a new one refuses and says why.
    /// Reads files, so it is never called under the slots' lock.
    fn keeps_refused_opencode(&self, first: &str, evicted: bool, followed: &Arc<Run>) -> bool {
        let opencode_in =
            kept_agent(&self.slots(), first, evicted, followed).and_then(|kept| kept.opencode_in);

        opencode_in.is_some_and(|folder| crate::acp::opencode_refused_in(&folder))
    }

    /// Returns whether `thread`, of a pull request or launched by Autopilot, must be treated as
    /// untrusted (Seatbelt sandbox + safe mode): checks the persisted `Thread::untrusted` flag
    /// first (surviving pipeline pruning and cross-window opens), then falls back to both
    /// in-memory and on-disk pipelines for legacy threads created before `untrusted` existed.
    fn is_untrusted(&self, thread: &Thread) -> bool {
        thread.untrusted
            || self
                .pipeline_or_on_disk(&thread.id)
                .is_some_and(|pipeline| pipeline.is_untrusted())
    }

    /// Whether `thread` may start from code others wrote, whose own rules (`AGENTS.md`) its agents
    /// are not pointed to: each untrusted one but an issue's, which starts from the engineer's
    /// branch. One whose pipeline is no longer known counts as such.
    fn holds_others_code(&self, thread: &Thread) -> bool {
        self.is_untrusted(thread)
            && self
                .pipeline_or_on_disk(&thread.id)
                .is_none_or(|pipeline| pipeline.kind == crate::lane::WorkKind::PullRequest)
    }

    /// The latest turn of the thread that starts with run `first`, the run a note was sent in:
    /// `first` or its latest follow-up, where a memory is drafted ([`Runner::draft`]). `None`
    /// when the run has no thread (its thread was forgotten), or its thread ended
    /// (applied or discarded): the Remember dialog then starts from the note's text. Reads the
    /// record, and the header of every newer run for each follow-up.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `first` is not a run id; as [`thread::find`];
    /// [`Error::ReadRun`] when the runs directory cannot be listed.
    pub(crate) fn thread_tip(&self, first: &str) -> Result<Option<String>> {
        checked_run_number(first)?;
        let Some(record) = thread::find(&self.repo, first)? else {
            return Ok(None);
        };
        if record.state.ended() {
            return Ok(None);
        }

        self.last_follower(first).map(Some)
    }

    /// The last of the follow-ups that lead on from run `from`, or `from` itself. Reads the header
    /// of every newer run.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `from` is not a run id; [`Error::ReadRun`] when the runs
    /// directory cannot be listed.
    fn last_follower(&self, from: &str) -> Result<String> {
        let first_number = checked_run_number(from)?;
        let dir = self.repo.runs_dir();
        let mut numbers = run_numbers(&dir).map_err(cannot_read(&dir))?;
        numbers.retain(|&n| n > first_number);
        numbers.sort_unstable();

        let mut tip = from.to_owned();
        // Follow-ups always have higher run numbers than the run they follow, so one ascending
        // pass over newer headers finds the tip in O(M) instead of O(K * M).
        for newer in numbers {
            if let Ok(header) = read_header(&log_file(&dir, &format!("R{newer}")))
                && header
                    .follow_up
                    .as_ref()
                    .is_some_and(|follow_up| follow_up.of == tip)
            {
                tip = header.id;
            }
        }

        Ok(tip)
    }

    /// Asks the thread whose latest turn is run `of` to draft a team memory about `note`, as a
    /// note's prompt quotes it, and returns the draft run's id (docs/review-assist.md, "Postil
    /// writes memory"). The run is read-only whatever its thread's mode, marked `remember: {of}`
    /// in its header, and its reply ends with the draft ([`RunView`]'s `draft`). It goes to a
    /// fresh `agent` told the thread so far, a sidecar: the thread's kept agent is parked beside
    /// it, untouched, and a follow-up of `of` afterwards still goes on in its conversation. It
    /// carries `of`'s notes, so it goes with them, and is never the Run tab's latest run. Waits
    /// for locks as [`Runner::follow_up`] does.
    ///
    /// The agent gets no team memory: a draft run must not write memory itself, and the recall
    /// it would offer is the engineer's next step, in the dialog.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] for a run that is a review, an analysis or a memory draft, or one
    /// another run already follows; and as [`Runner::follow_up`] for the thread and its launch.
    pub(crate) fn draft(
        self: &Arc<Self>,
        of: &str,
        agent: AgentChoice,
        note: &str,
    ) -> Result<String> {
        let thread = self.thread(of)?;
        let followed = thread
            .last()
            .expect("a thread holds at least the run it ends with");
        let notes = {
            let state = followed.state();
            let kind = if state.header.review.is_some() {
                Some("a review")
            } else if state.header.analysis.is_some() {
                Some("an analysis")
            } else if state.header.remember.is_some() {
                Some("a memory draft")
            } else {
                None
            };
            if let Some(kind) = kind {
                return Err(Error::BadRequest(format!(
                    "{of} is {kind}: draft from the thread of a note"
                )));
            }

            state.header.notes.clone()
        };

        self.refuse_if_followed(of, "draft after")?;

        let raw_first = thread[0].state().header.id.clone();
        let first = self.thread_of_first_run(raw_first);
        let record = self.open_thread(&first)?;
        // Always a fresh agent with no team memory, a sidecar beside the thread's author
        // (`Runner::launch`): a memory it wrote would be an external write the engineer did not
        // save (decided 2026-11-27), and the author's conversation stays as it was, for the
        // engineer's next follow-up.
        let prompt = Prompt {
            text: fresh_draft(&thread, note, record.mode, PromptProfile::of(&agent.name)),
            files: thread_files(&thread, record.mode),
        };

        let origin = Origin::Remember(Remember { of: of.to_owned() });
        let new = NewRun {
            untrusted_checkout: self.is_untrusted(&record),
            ..NewRun::new(
                agent,
                TeamMemory::Off,
                origin,
                Place::Open(Box::new(record)),
            )
        };

        let mut id = None;
        self.launch(self.slots(), new, |run| {
            id = Some(run.to_owned());
            Ok(Content { notes, prompt })
        })?;

        Ok(id.expect("launch succeeded, so Run::create called the content closure"))
    }

    /// The runs of the thread that ends with run `of`: the run of notes it started from, then
    /// each follow-up in order, `of` last.
    fn thread(&self, of: &str) -> Result<Vec<Arc<Run>>> {
        let mut thread = vec![self.run_by_id(of)?];
        // The number of the log last read: its file's, not its header's, which a hand edit
        // could change.
        let mut number = run_number(of).expect("run_by_id read run `of`, so its id parses");
        loop {
            let before = thread
                .last()
                .expect("the thread starts with one run")
                .state()
                .header
                .follow_up
                .as_ref()
                .map(|follow_up| follow_up.of.clone());
            let Some(before) = before else { break };
            // A follow-up is created after the run it follows, so each step goes to a lower
            // number and the walk ends. A log edited by hand could say otherwise.
            number = run_number(&before)
                .filter(|older| *older < number)
                .ok_or_else(|| Error::NoSuchRun {
                    id: format!("R{number}"),
                    problem: format!("it follows {before}, which is not an older run"),
                })?;
            thread.push(self.run_by_id(&before)?);
        }

        thread.reverse();

        Ok(thread)
    }

    /// The run a follow-up of run `named` follows: `named`, or the latest turn of its thread
    /// ([`Runner::latest_turn`]) when it is a stage of a pipeline that no run follows. Followed
    /// itself, a judge's run would start a second line of turns beside the implementer's.
    ///
    /// # Errors
    ///
    /// As [`Runner::last_follower`].
    pub(crate) fn turn_to_follow(&self, named: &str) -> Result<String> {
        let Some(thread) = self.thread_of_pipeline_run(named) else {
            return Ok(named.to_owned());
        };
        if self.followed_by(named)?.is_some() {
            return Ok(named.to_owned());
        }

        self.latest_turn(&thread)
    }

    /// Refuses what goes on from run `of` when another run already does, saying to `act` on
    /// that one instead.
    fn refuse_if_followed(&self, of: &str, act: &str) -> Result<()> {
        match self.followed_by(of)? {
            Some(next) => Err(Error::BadRequest(format!(
                "{next} already follows {of}: {act} {next}"
            ))),
            None => Ok(()),
        }
    }

    /// The run that already follows run `of`, if any, read from the headers of the newer
    /// logs. A log that cannot be read is passed over: it follows nothing the page can show.
    fn followed_by(&self, of: &str) -> Result<Option<String>> {
        let number = run_number(of).expect("follow_up read run `of`, so its id parses");
        let dir = self.repo.runs_dir();
        let numbers = run_numbers(&dir).map_err(cannot_read(&dir))?;

        Ok(numbers
            .into_iter()
            .filter(|newer| *newer > number)
            .find_map(|newer| {
                let header = read_header(&log_file(&dir, &format!("R{newer}"))).ok()?;
                (header.follow_up?.of == of).then_some(header.id)
            }))
    }

    /// Starts a review of run `of` by `reviewers`, in order (`review.rs`): each stage is a run
    /// of its own, started with a fresh agent when the one before it ends well. The judge's
    /// stage takes snapshots as [`Runner::send`] does; a proposer, which may not edit, none.
    ///
    /// # Errors
    ///
    /// [`Error::TurnRunning`] while a run of the thread is under way in this window, and
    /// [`Error::RunElsewhere`] while another window's is; [`Error::BadRequest`] with no
    /// reviewers, for a run that is itself a review, a follow-up, or a run that only read; as
    /// [`Runner::view_of`] for the reviewed run; [`Error::WriteRun`] when the first stage's
    /// log cannot be created; and as [`Runner::open_thread`] for the thread, and
    /// [`Runner::launch`].
    pub(crate) fn review(
        self: &Arc<Self>,
        of: &str,
        reviewers: Vec<AgentChoice>,
        memory: TeamMemory,
    ) -> Result<()> {
        if reviewers.is_empty() {
            return Err(Error::BadRequest(
                "no reviewers are set: add them in Settings".to_owned(),
            ));
        }

        let ReviewInputs {
            notes,
            mut work,
            files,
            snapshots,
        } = if let Some(pipeline) = self.pipeline_or_on_disk(of) {
            self.pipeline_review_inputs(of, &pipeline)?
        } else {
            // A later stage's run, or a retry's, is its lane's work: no more ready than the lane.
            if let Some(lane) = self
                .thread_of_pipeline_run(of)
                .and_then(|id| self.pipeline_or_on_disk(&id))
            {
                refuse_unfinished(&lane.id, lane.status)?;
            }

            let reviewed = self.run_by_id(of)?;
            let state = reviewed.state();
            if state.header.review.is_some() {
                return Err(Error::BadRequest(format!("{of} is itself a review")));
            }

            if state.header.read_only {
                return Err(Error::BadRequest(format!(
                    "{of} only read: there are no changes to review"
                )));
            }

            // A review reviews the run of notes a thread started from (docs/design.md,
            // "Follow-ups"); the page shows it there.
            if let Some(follow_up) = &state.header.follow_up {
                return Err(Error::BadRequest(format!(
                    "{of} is a follow-up of {}: review the run its thread started from",
                    follow_up.of
                )));
            }

            let work = state.work();
            let files = edited_files(&work.diffs);
            let snapshots = ReviewSnapshots {
                before: state.snapshot(Point::Before).map(str::to_owned),
                after: state.snapshot(Point::After).map(str::to_owned),
            };
            ReviewInputs {
                notes: state.header.notes.clone(),
                work,
                files,
                snapshots,
            }
        };
        self.add_command_edits(
            &mut work,
            snapshots.before.as_deref(),
            snapshots.after.as_deref(),
        );

        let chain = Chain {
            stage: Stage {
                of: of.to_owned(),
                reviewer: 1,
                reviewers: reviewers.len(),
            },
            reviewers,
            work,
            notes,
            files,
            findings: Vec::new(),
            memory,
        };

        self.start_stage(chain, Some(snapshots), None)
    }

    /// Builds the review inputs for a completed writable pipeline (Issue or writable Fix PR),
    /// refreshing `work.diffs`, `files`, and `work.reply` from git/latest follow-ups so a final
    /// review inspects every edit on the thread's branch rather than only the initial stage.
    fn pipeline_review_inputs(
        &self,
        of: &str,
        pipeline: &pipeline::PipelineRun,
    ) -> Result<ReviewInputs> {
        if pipeline.kind == crate::lane::WorkKind::PullRequest && !pipeline.writable_pr {
            return Err(Error::BadRequest(format!(
                "{of} only read: there are no changes to review"
            )));
        }

        refuse_unfinished(of, pipeline.status)?;

        let Some(impl_id) = pipeline.implement_run_id.as_deref() else {
            return Err(Error::BadRequest(format!(
                "{of} has no implementation run to review"
            )));
        };

        let mut work = self.work_for_issue_review(pipeline, review::MemoryBlock::default());
        let impl_run = self.run_by_id(impl_id)?;
        let (before, impl_after) = {
            let state = impl_run.state();
            (
                state.snapshot(Point::Before).map(str::to_owned),
                state.snapshot(Point::After).map(str::to_owned),
            )
        };

        let thread = thread::find(&self.repo, of).ok().flatten();
        let before = before.or_else(|| thread.as_ref().map(|t| t.fork.clone()));
        let after = thread
            .as_ref()
            .map(|t| t.tip.clone())
            .or(impl_after.clone());

        let mut files = edited_files(&work.diffs);
        if let (Some(from), Some(to)) = (before.as_deref(), after.as_deref())
            && from != to
            && (after.as_deref() != impl_after.as_deref() || work.diffs.is_empty())
            && let Ok(changed) = self.repo.changed_paths(from, to)
        {
            let (diffs, unshown) = self.diffs_at(from, to, changed);
            if !diffs.is_empty() {
                work.diffs = diffs;
                files = edited_files(&work.diffs);
            } else if !unshown.is_empty() {
                files = unshown.iter().take(MAX_DIFF_FILES).cloned().collect();
            }
            work.unshown = unshown;
        }

        if let Some(latest_id) = pipeline.history_run_ids.last()
            && latest_id != impl_id
            && let Ok(latest_run) = self.run_by_id(latest_id)
        {
            let latest_work = latest_run.state().work();
            if !latest_work.reply.trim().is_empty() {
                work.reply = latest_work.reply;
            }
        }

        Ok(ReviewInputs {
            notes: Vec::new(),
            work,
            files,
            snapshots: ReviewSnapshots { before, after },
        })
    }

    /// The files of `changed` as trees `from` and `to` hold them, one deleted as a diff to
    /// nothing, and the paths of those not shown: past [`MAX_DIFF_FILES`], or with a side that
    /// is not text or too large, whose diff would read as a file emptied, or made anew.
    fn diffs_at(
        &self,
        from: &str,
        to: &str,
        mut changed: Vec<ChangedPath>,
    ) -> (Vec<review::Diff>, Vec<String>) {
        let past = changed.split_off(changed.len().min(MAX_DIFF_FILES));
        let paths: Vec<&str> = changed
            .iter()
            .map(|changed| changed.path.as_str())
            .collect();
        let mut before = self.repo.read_many_at(from, &paths);
        let mut after = self.repo.read_many_at(to, &paths);
        let mut diffs = Vec::new();
        let mut unshown = Vec::new();
        for ChangedPath { change, path } in changed {
            let (prev, next) = (before.remove(&path), after.remove(&path));
            let whole = (prev.is_some() || change == Change::Added)
                && (next.is_some() || change == Change::Deleted);
            if whole {
                diffs.push(review::Diff {
                    path,
                    before: prev,
                    after: next.unwrap_or_default(),
                });
            } else {
                unshown.push(path);
            }
        }

        unshown.extend(past.into_iter().map(|changed| changed.path));

        (diffs, unshown)
    }

    /// Adds to `work` the files that differ between the snapshots `before` and `after` and that
    /// none of its edits names: a file an agent wrote through a command (`cat > a.py`) reports
    /// no edit, and a reviewer shown only the others takes it for work not done. Without both
    /// snapshots, or when they cannot be compared, `work` stays as it was.
    fn add_command_edits(
        &self,
        work: &mut review::Work,
        before: Option<&str>,
        after: Option<&str>,
    ) {
        let (Some(before), Some(after)) = (before, after) else {
            return;
        };
        if before == after {
            return;
        }

        let Ok(mut changed) = self.repo.changed_paths(before, after) else {
            return;
        };

        let named: HashSet<&str> = work.diffs.iter().map(|diff| diff.path.as_str()).collect();
        changed.retain(|changed| !named.contains(changed.path.as_str()));
        let (diffs, unshown) = self.diffs_at(before, after, changed);
        work.diffs.extend(diffs);
        // Not added to: a pipeline's work may have been through here before.
        work.unshown = unshown;
    }

    /// Reads only the header of run `of` (line 1 of its log), avoiding full `.jsonl` entry
    /// parsing when callers only need metadata such as `agent`, `notes`, or `follow_up`.
    fn header_by_id(&self, of: &str) -> Result<log::Header> {
        let number = checked_run_number(of)?;

        if let Some(run) = self.own_run(of) {
            return Ok(run.state().header.clone());
        }

        let file = log_file(&self.repo.runs_dir(), &format!("R{number}"));
        if !file.exists() {
            return Err(no_such_run(of)("there is no such run log".to_owned()));
        }

        read_header(&file).map_err(no_such_run(of))
    }

    /// Run `of` when it is one of this window's threads' latest, a parked author's, or its
    /// latest run. Takes the slots for the look only.
    fn own_run(&self, of: &str) -> Option<Arc<Run>> {
        let slots = self.slots();
        slots
            .by_thread
            .values()
            .flat_map(|slot| {
                [
                    slot.run.as_ref(),
                    slot.author.as_ref().map(|author| &author.run),
                ]
            })
            .flatten()
            .chain(slots.latest.as_ref())
            .find(|run| run.state().header.id == of)
            .cloned()
    }

    /// The run `of`, this window's when it is one of its threads' latest, else read from its
    /// log.
    fn run_by_id(&self, of: &str) -> Result<Arc<Run>> {
        let number = checked_run_number(of)?;

        if let Some(run) = self.own_run(of) {
            return Ok(run);
        }

        let file = log_file(&self.repo.runs_dir(), &format!("R{number}"));
        let Ok(meta) = fs::metadata(&file) else {
            return Err(no_such_run(of)("there is no such run log".to_owned()));
        };
        let modified = meta.modified().ok();
        let len = meta.len();
        {
            let mut cache = lock(&self.disk_runs);
            if let Some(pos) = cache
                .iter()
                .position(|entry| entry.id == of && entry.len == len && entry.modified == modified)
            {
                let entry = cache.remove(pos);
                let run = Arc::clone(&entry.run);
                cache.push(entry);

                return Ok(run);
            }
        }

        let run = Run::read(&file).map(Arc::new).map_err(no_such_run(of))?;
        {
            let mut cache = lock(&self.disk_runs);
            if let Some(pos) = cache.iter().position(|entry| entry.id == of) {
                cache.remove(pos);
            } else if cache.len() >= DISK_RUN_CACHE_CAP {
                cache.remove(0);
            }
            cache.push(CachedDiskRun {
                id: of.to_owned(),
                modified,
                len,
                run: Arc::clone(&run),
            });
        }

        Ok(run)
    }

    /// Starts `chain`'s current stage as a new run, with a fresh agent, so a reviewer never
    /// inherits the reviewed agent's conversation; `chain` becomes the review under way. The
    /// stage works in the reviewed run's thread, read again for each stage. The first stage
    /// gets the reviewed run's `snapshots`, and its start recalls the review's team memories,
    /// which the chain then carries to the stages after it.
    fn start_stage(
        self: &Arc<Self>,
        chain: Chain,
        snapshots: Option<ReviewSnapshots>,
        advancing: Option<(&str, &Arc<Run>)>,
    ) -> Result<()> {
        // Prepare the thread check, diff prompt, and repo guidance outside `self.slots()` so
        // disk I/O and LCS diffing never stall page requests or other live agents' callbacks.
        // `launch` re-reads the thread under its lock. Resolve non-root pipeline stage runs
        // back to their pipeline's root thread id.
        let thread_id = self.thread_of_first_run(chain.stage.of.clone());
        let record = self.open_thread(&thread_id)?;
        let reviewer = chain.reviewers[chain.stage.reviewer - 1].clone();
        let (base_text, access, role) = if chain.stage.judges() {
            (
                review::judge_prompt(&chain.work, &chain.findings),
                SkillAccess::ReadWrite,
                standards::Role::ReviewJudge,
            )
        } else {
            (
                review::propose_prompt(&chain.work, PromptProfile::of(&reviewer.name)),
                SkillAccess::ReadOnly,
                standards::Role::ReviewPropose,
            )
        };

        let untrusted_checkout = self.is_untrusted(&record);
        let guidance = self.guidance(role, self.holds_others_code(&record), chain.memory);
        let with_standards = standards::attach_to_prompt(&base_text, role, &guidance);
        let text = skills::apply_to_prompt(
            &with_standards,
            &reviewer.name,
            SkillTask::Review,
            access,
            None,
        );
        let content = Content {
            notes: chain.notes.clone(),
            prompt: Prompt {
                text,
                files: chain.files.clone(),
            },
        };

        let (memory, origin) = (chain.memory, Origin::Review(chain.stage.clone()));
        let new = NewRun {
            review: Some(chain),
            review_recall: snapshots,
            skill_task: Some((SkillTask::Review, access)),
            untrusted_checkout,
            ..NewRun::new(reviewer, memory, origin, Place::Open(Box::new(record)))
        };

        let mut slots = self.slots();
        if let Some((thread, ended)) = advancing {
            let closed = slots.closed;
            let Some(slot) = slots.by_thread.get_mut(thread) else {
                return Ok(());
            };
            slot.advancing = false;
            if closed {
                return Err(Error::Closing("the project"));
            }

            if !slot.holds(ended) {
                return Ok(());
            }
        }

        self.launch(slots, new, |_| Ok(content))
    }

    /// Starts the review's next stage, once `goes_on` moved the chain to it as stage `ended`
    /// ended. Runs on the ended agent's reader thread, and replaces that agent there, as
    /// [`on_event`] does with an agent that exited: [`Agent`]'s drop kills and reaps the
    /// process but never joins its threads, and the reader holds none of the agent's locks
    /// while it delivers an event.
    fn advance(self: &Arc<Self>, thread: &str, ended: &Arc<Run>) {
        struct ClearAdvancing<'a> {
            runner: &'a Runner,
            thread: &'a str,
        }
        impl Drop for ClearAdvancing<'_> {
            fn drop(&mut self) {
                if let Some(slot) = self.runner.slots().by_thread.get_mut(self.thread) {
                    slot.advancing = false;
                }
            }
        }

        let chain = {
            let mut slots = self.slots();
            // A stop, the thread's end, or another review meanwhile took the chain, or replaced
            // its run.
            let Some(slot) = slots.by_thread.get_mut(thread) else {
                return;
            };
            if !slot.holds(ended) {
                return;
            }

            let Some(chain) = slot.chain.take() else {
                return;
            };

            slot.advancing = true;
            chain
        };

        let _guard = ClearAdvancing {
            runner: self,
            thread,
        };

        if let Err(error) = self.start_stage(chain, None, Some((thread, ended))) {
            if matches!(error, Error::Closing(_)) {
                return;
            }
            // The chain went with the stage that could not start, so the review ends, and the
            // stage that ended says why.
            ended.state().problem.get_or_insert(format!(
                "the next reviewer could not start: {}",
                error_chain(&error)
            ));
            (self.notify)();
        }
    }

    /// Makes `new` its thread's run and its review the one under way there, and this window's
    /// latest run, sends the run to its agent, then tells the page. What the run carries and
    /// sends comes from `content`, called once the run has its place ([`Run::create`]). The
    /// thread is placed as [`Runner::place`] says. A new thread's snapshot before, the commit
    /// it starts from, is recorded on the start thread once its worktree is made
    /// ([`Runner::start`]). The slot changes only once the run's log exists, so a launch that
    /// fails leaves the review and the kept agent as they were. The agents it replaces or lets
    /// go are dropped after `slots` is released.
    ///
    /// A run in a thread that only reads ([`Mode::Read`]) is read-only in its header, so every
    /// run of the thread is, follow-ups included, whatever started them; it takes no snapshot.
    /// A proposing reviewer takes none either, and a memory draft, read-only in any thread,
    /// neither: it commits what was left in the worktree before it, as every run does, and its
    /// edits are undone.
    ///
    /// # Errors
    ///
    /// [`Error::TurnRunning`] while a run of the thread is under way in this window, as
    /// [`Run::create`]; the error of `content`; and as [`Runner::place`], which fails the run
    /// too.
    ///
    /// [`Error::Internal`] when the launch panicked: its run, if it has one by then, has failed,
    /// and nothing is left reserved, so callers do as for any launch that failed.
    fn launch(
        self: &Arc<Self>,
        slots: MutexGuard<'_, Slots>,
        new: NewRun,
        content: impl FnOnce(&str) -> Result<Content>,
    ) -> Result<()> {
        let mut made = None;
        panics::catch(|| self.launch_now(slots, new, content, &mut made)).unwrap_or_else(
            |problem| {
                if let Some(Launching { run, id, thread }) = made {
                    self.end_run_after_panic(&run, &id, thread.as_ref(), &problem);
                }

                Err(Error::Internal(problem))
            },
        )
    }

    /// [`Runner::launch`], which puts the run in `made` once there is one.
    #[expect(
        clippy::too_many_lines,
        reason = "keeps slot reservation, lock-free run creation/placement, and agent spawn in one linear transaction"
    )]
    fn launch_now(
        self: &Arc<Self>,
        mut slots: MutexGuard<'_, Slots>,
        new: NewRun,
        content: impl FnOnce(&str) -> Result<Content>,
        made: &mut Option<Launching>,
    ) -> Result<()> {
        struct LaunchReservation<'a> {
            runner: &'a Runner,
            open_thread: Option<(String, bool)>,
            analysis: bool,
            notes: Vec<String>,
            active: bool,
        }
        impl LaunchReservation<'_> {
            fn clear_under(&mut self, slots: &mut Slots) {
                if !self.active {
                    return;
                }

                self.active = false;
                if let Some((thread_id, inserted_placeholder)) = &self.open_thread
                    && let Some(slot) = slots.by_thread.get_mut(thread_id)
                {
                    slot.launching = false;
                    let unused = slot.run.is_none() && matches!(slot.agent, Held::None);
                    if *inserted_placeholder && unused {
                        slots.by_thread.remove(thread_id);
                    }
                }

                if self.analysis {
                    slots.launching_analysis = false;
                }

                for note in &self.notes {
                    slots.launching_notes.remove(note);
                }
            }
        }
        impl Drop for LaunchReservation<'_> {
            fn drop(&mut self) {
                if self.active {
                    let mut slots = self.runner.slots();
                    self.clear_under(&mut slots);
                }
            }
        }

        if slots.closed {
            return Err(Error::Closing("the project"));
        }

        // A worktree still being made or a launch in flight counts as busy, and so does an
        // answer whose pipeline may go on in the thread.
        if let Place::Open(thread) = &new.place
            && (slots.by_thread.get(&thread.id).is_some_and(Slot::busy)
                || self.takes_answer(&thread.id))
        {
            return Err(Error::TurnRunning);
        }

        let NewRun {
            agent,
            memory,
            origin,
            conversation,
            review,
            review_recall,
            stage_read_only,
            skill_task,
            untrusted_checkout,
            read_only_sandbox,
            reserve_notes,
            place,
        } = new;
        let is_analysis = matches!(origin, Origin::Analysis(_));

        // A memory draft and a review's stages are sidecars: they run on an agent of their
        // own, and the thread's author agent stays, parked, for the engineer's next follow-up
        // (docs/design.md, "Sidecar runs keep the author").
        let sidecar = matches!(origin, Origin::Remember(_) | Origin::Review(_));
        let review_sidecar = matches!(origin, Origin::Review(_));

        if is_analysis && slots.analyzing() {
            return Err(analysis_under_way());
        }

        let open_thread = if let Place::Open(thread) = &place {
            let inserted_placeholder = !slots.by_thread.contains_key(&thread.id);
            slots
                .by_thread
                .entry(thread.id.clone())
                .or_insert_with(|| Slot::new((**thread).clone()))
                .launching = true;

            Some((thread.id.clone(), inserted_placeholder))
        } else {
            None
        };

        if is_analysis {
            slots.launching_analysis = true;
        }

        for note in &reserve_notes {
            slots.launching_notes.insert(note.clone());
        }

        let mut reservation = LaunchReservation {
            runner: self,
            open_thread,
            analysis: is_analysis,
            notes: reserve_notes,
            active: true,
        };

        // Release `slots` before `create_run` (`runs/active.lock`, `hold_thread_lock`,
        // `review.lock`, `pipelines.lock`) and `place` (`git commit`, `threads.lock`) so
        // blocking I/O never stalls other live agents and `slots` is never held across
        // `hold_thread_lock` (preserving `hold_thread_lock -> slots` order everywhere).
        drop(slots);

        let snapshot = place.mode() == Mode::Work
            && !stage_read_only
            && !matches!(&origin, Origin::Review(stage) if !stage.judges())
            && !matches!(origin, Origin::Remember(_) | Origin::Plan(_));

        let listed = !matches!(
            origin,
            Origin::Analysis(_) | Origin::Remember(_) | Origin::Plan(_)
        );

        let Created { run, prompt, marks } =
            self.create_run(&agent, origin, &place, stage_read_only, content)?;
        *made = Some(Launching {
            run: Arc::clone(&run),
            // A new thread is named after its first run.
            id: match &place {
                Place::Open(thread) => thread.id.clone(),
                Place::New { .. } => run.state().header.id.clone(),
            },
            thread: None,
        });
        let (thread, worktree) = match self.place(&run, place, snapshot, untrusted_checkout) {
            Ok(placed) => placed,
            Err(error) => {
                run.record(Entry::Failed {
                    error: error_chain(&error),
                });
                (self.notify)();

                return Err(error);
            }
        };

        if let Some(made) = made {
            made.thread = Some(thread.clone());
        }
        #[cfg(test)]
        self.panic_if("launch");

        // The kept agent's session is to run this run: on record before the prompt goes, as a
        // new session is (`run/start.rs`), so a restart while it runs leaves a follow-up of it
        // to reopen. Written without the slots' lock, which `threads.lock` is never taken
        // under. Should the agent go before the lock is taken again, the session is reopened
        // and kept again, or the run fails, and a failed run is reopened by no follow-up.
        let kept_session = matches!(conversation, Conversation::Kept(_))
            .then(|| self.slots().live_session(&thread.id, &agent))
            .flatten();
        if let Some(session) = kept_session {
            self.session_runs(&thread, &run, &session);
        }

        #[cfg(test)]
        if matches!(conversation, Conversation::Kept(_)) {
            self.pass_kept_gate();
        }

        let mut slots = self.slots();
        reservation.clear_under(&mut slots);

        let id = thread.id.clone();
        let new_thread = matches!(worktree, Worktree::Make { .. });
        if slots.closed {
            if new_thread {
                self.drop_new_thread(&id);
            }

            let error = Error::Closing("the project");
            let msg = error_chain(&error);
            run.record(Entry::Failed { error: msg.clone() });
            let run_id = run.state().header.id.clone();
            drop(slots);
            self.fail_pipeline_run(&id, &run_id, msg);
            self.finish_plan_run(&run);
            (self.notify)();

            return Err(error);
        }

        // Only in a worktree on disk: a follow-up chose the kept agent before it held the
        // thread's lock, and another window may have evicted the thread since. Its worktree is
        // then made again on the start thread, which a reused agent would skip.
        let reuse = matches!(worktree, Worktree::Made)
            && matches!(conversation, Conversation::Kept(_))
            && slots.has_live_agent(&id, &agent);
        // The kept agent went since the follow-up chose it: the thread's session is reopened
        // in its place when it can be, with the same prompt, which a reopened session gets too.
        let conversation = match conversation {
            Conversation::Kept(Some(from)) if !reuse => Conversation::Reopen(from),
            Conversation::Kept(None) if !reuse => {
                return Err(self.kept_agent_lost(&run, slots));
            }
            conversation => conversation,
        };

        // A sidecar keeps the thread's author beside it, a process too: room is made for both,
        // and when there is none the author goes, as before sidecars kept it.
        let keeping = sidecar && slots.by_thread.get(&id).is_some_and(Slot::can_park);
        // A fresh agent may take the place of another thread's idle one.
        let evicted = if reuse {
            Released::default()
        } else {
            slots.make_room(&id, usize::from(keeping))
        };

        let parks = keeping && slots.room_beside_author(&id);

        slots.launches += 1;
        let used = slots.launches;

        // The Run tab follows the latest run, and lists runs of notes only.
        if listed {
            slots.latest = Some(Arc::clone(&run));
        }

        let slot = slots
            .by_thread
            .entry(id.clone())
            .or_insert_with(|| Slot::new(thread.clone()));
        slot.chain = review;
        slot.making = !matches!(worktree, Worktree::Made);

        // A run that goes on in the author's conversation takes the author back from where a
        // sidecar parked it, and the sidecar's agent, if still held, goes.
        let unparked = if reuse {
            slot.unpark()
        } else {
            Released::default()
        };

        let parked = parks && slot.park(review_sidecar);
        let prev_session_cost = reuse.then(|| slot.run.as_deref()?.session_cost()).flatten();
        let prev_context = reuse.then(|| slot.run.as_deref()?.context()).flatten();

        slot.run = Some(Arc::clone(&run));
        slot.thread = thread.clone();
        slot.used = used;
        let (replaced, start_failed) = if reuse && let Held::Ready { agent: kept, .. } = &slot.agent
        {
            run.set_cost_baseline(prev_session_cost);
            run.set_context_baseline(prev_context);
            begin(kept, &run, &marks, &prompt, &thread.path);
            (unparked, None)
        } else {
            // The thread's agent kept from its last run, if any, is stopped when this is
            // dropped; a parked author stays only beside a sidecar.
            let replaced = if parked {
                slot.release_agent()
            } else {
                slot.release()
            };

            let untrusted_checkout = untrusted_checkout || thread.untrusted;
            let sandbox = if read_only_sandbox {
                SandboxMode::ReadOnly
            } else {
                SandboxMode::for_untrusted(untrusted_checkout)
            };
            let reopen = match conversation {
                Conversation::Reopen(from) => Some(from),
                Conversation::Kept(_) | Conversation::Fresh => None,
            };
            let pending = Pending {
                agent,
                memory,
                run: Arc::clone(&run),
                ids: marks,
                prompt,
                generation: slot.generation,
                thread,
                worktree,
                review_recall,
                skill_task,
                untrusted_checkout,
                sandbox,
                reopen,
            };

            let mut start_failed = None;
            if let Err(error) = self.start(pending) {
                // No thread will make the worktree: the thread goes, as one whose worktree
                // could not be made does, before the failure ends the run and with it the
                // thread's lock, so no window takes the thread meanwhile.
                slot.making = false;
                if new_thread {
                    self.drop_new_thread(&id);
                }

                let msg = format!("cannot start a thread for the agent: {error}");
                run.record(Entry::Failed { error: msg.clone() });
                let run_id = run.state().header.id.clone();
                start_failed = Some((run_id, msg));
            }

            (replaced, start_failed)
        };

        drop(slots);

        // Dropping an agent waits for its process to be reaped.
        drop(replaced);
        drop(evicted);
        if let Some((run_id, msg)) = start_failed {
            self.fail_pipeline_run(&id, &run_id, msg);
            self.finish_plan_run(&run);
        }

        (self.notify)();

        Ok(())
    }

    /// Creates the log of a run of `agent` in `place`, started as `origin` says
    /// ([`Run::create`]), with the notes and prompt `content` gives once the run has its place.
    /// Its header is read-only when its thread only reads, and for a memory draft.
    ///
    /// # Errors
    ///
    /// As [`Run::create`], and the error of `content`.
    #[expect(
        clippy::too_many_arguments,
        reason = "each parameter is an independent launch property passed once from `Runner::launch`"
    )]
    fn create_run(
        &self,
        agent: &AgentChoice,
        origin: Origin,
        place: &Place,
        stage_read_only: bool,
        content: impl FnOnce(&str) -> Result<Content>,
    ) -> Result<Created> {
        let read_only = stage_read_only
            || place.mode() == Mode::Read
            || matches!(origin, Origin::Remember(_) | Origin::Plan(_));
        // A follow-up and a review mark no note sent: the notes went to the run they follow or
        // review. An ask, the run of notes in a thread that only reads, is saved sent in its
        // run already (`notes::save_ask`).
        let marks_sent = matches!(origin, Origin::Notes) && !read_only;
        let mut sent = None;
        let opening = |id: &str| {
            let Content { notes, prompt } = content(id)?;
            let text = prompt.text.clone();
            sent = Some(prompt);

            Ok(Opening {
                agent: &agent.name,
                effort: agent.effort.clone(),
                notes,
                prompt: text,
                origin,
                read_only,
            })
        };

        let dir = self.repo.runs_dir();
        let run = Run::create(&dir, place.in_thread(), self.usage_sink(), opening)?;
        let marks = if marks_sent {
            run.state().header.notes.clone()
        } else {
            Vec::new()
        };

        Ok(Created {
            run: Arc::new(run),
            prompt: sent.expect("Run::create succeeded, so it called the opening closure"),
            marks,
        })
    }

    /// The thread `run` works in, as `place` says, and whether its worktree is still to be
    /// made. Called while `run` holds the thread's lock, so the thread is read under it. In an
    /// open thread, first commits what was left in the worktree and takes that commit as the
    /// snapshot before the run, when `snapshot`.
    ///
    /// # Errors
    ///
    /// For a new thread as [`thread::plan`] and [`thread::add`], the thread's lock file then
    /// removed; for an open one as [`Runner::open_thread`]; and without `snapshot` (a
    /// proposer, or a thread that only reads), as [`Runner::commit_worktree`].
    fn place(
        &self,
        run: &Run,
        place: Place,
        snapshot: bool,
        untrusted: bool,
    ) -> Result<(Thread, Worktree)> {
        let (mut thread, worktree, opened_repo) = match place {
            Place::New { fork, title, mode } => {
                match self.new_thread(run, &fork, &title, (mode, untrusted)) {
                    Ok(thread) => (thread, Worktree::Make { snapshot }, None),
                    Err(error) => {
                        // No record names the thread, so nothing would ever forget its lock file.
                        // Removed while the run still holds the lock (its failure is recorded
                        // after this returns), so no window can take the thread, and lock the file
                        // being removed, meanwhile.
                        let id = run.state().header.id.clone();
                        remove_thread_lock(&self.repo.runs_dir(), &id);
                        return Err(error);
                    }
                }
            }
            Place::Open(record) => {
                let record = *record;
                let id = record.id;
                let (thread, opened_repo) = self.open_thread_with_repo(&id, true)?;
                let worktree = match thread.state {
                    State::Evicted => Worktree::Remake { snapshot },
                    State::Open | State::Applied | State::Discarded => Worktree::Made,
                };
                if !matches!(worktree, Worktree::Made) {
                    // Eviction takes the thread whose latest run is oldest first. A record
                    // that cannot be written leaves it older than it is, which is no harm.
                    drop(thread::update(&self.repo, &id, |stored| {
                        stored.last_run = thread::now();
                    }));
                }

                (thread, worktree, opened_repo)
            }
        };
        match worktree {
            // Its snapshot before is the fork commit, or the branch's commit for an evicted
            // thread, recorded on the start thread once the worktree is made: a run whose
            // worktree could not be made has no changes view, which would compare the
            // engineer's own files with that commit.
            Worktree::Make { .. } | Worktree::Remake { .. } => {}
            // Every run of an open thread starts from a commit of what was left there, a
            // read-only one's too: undoing its edits goes back to that commit, which must
            // hold the engineer's own commits and edits. Coalesce `last_run` + `tip` into one
            // `thread::update` and reuse `opened_repo` to avoid duplicate git/fsync work.
            Worktree::Made => {
                match self.commit_worktree(run, &thread, Point::Before, opened_repo) {
                    Ok(commit) => {
                        thread.tip.clone_from(&commit);
                        if snapshot {
                            run.record_snapshot(Point::Before, commit);
                        }
                    }
                    // A read-only run whose start could not be marked would be blamed, and
                    // undone, for what was left: it does not start.
                    Err(error) if !snapshot => return Err(error),
                    Err(error) => {
                        drop(thread::update(&self.repo, &thread.id, |stored| {
                            stored.last_run = thread::now();
                        }));
                        no_snapshot(run, &error);
                    }
                }
            }
        }
        Ok((thread, worktree))
    }

    /// Stops run `id` (module docs, "Stopping").
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when it is not under way in this window; [`Error::AgentExited`]
    /// when the agent is gone (its exit then ends the run).
    pub(crate) fn cancel(&self, id: &str) -> Result<()> {
        let mut slots = self.slots();
        let slot = slots
            .live_slot(id)
            .ok_or_else(|| Error::BadRequest(format!("{id} is not under way in this window")))?;
        let run = Arc::clone(
            slot.run
                .as_ref()
                .expect("live_slot found the slot by its run"),
        );
        let (started, asked) = {
            let state = run.state();
            (state.started, state.cancel_asked)
        };

        let thread = slot.thread.clone();
        let mut released = Released::default();
        let mut forced = false;
        let mut result = Ok(());

        // A stopped reviewer ends its review: the next stage does not start.
        slot.chain = None;
        if started {
            match asked {
                // A second Stop soon after the first is the same request (a double click, a
                // second Escape), not a force.
                Some(at) if at.elapsed() < FORCE_AFTER => {}
                Some(_) => {
                    // The agent did not stop when asked, so it is ended, and its exit is not
                    // reported over this. The run ends once the agent is gone (below).
                    released = slot.release_agent();
                    forced = true;
                }
                None => {
                    run.state().cancel_asked = Some(Instant::now());
                    run.record(Entry::CancelRequested);
                    if let Held::Ready { agent, .. } = &slot.agent {
                        // The requests this answered `cancelled` on the wire are closed in the
                        // log too, including one whose event is still on its way.
                        match agent.cancel() {
                            Ok(numbers) => {
                                for request in numbers {
                                    run.record(Entry::Answer {
                                        request,
                                        option: None,
                                    });
                                }
                            }
                            Err(error) => result = Err(error),
                        }
                    }
                }
            }
        } else {
            // The agent is still starting: it is stopped, and the run ends now. But while git
            // is making the worktree, which cannot be cut short, the run stays, and with it
            // the thread's lock that keeps other windows out of the worktree: the start
            // thread ends it once git is done.
            released = slot.release_agent();
            run.record(Entry::CancelRequested);
            if !slot.making {
                run.record(Entry::Ended {
                    reason: StopReason::Cancelled,
                });
            }
        }

        drop(slots);

        // A stopped run's requests wait for nobody any more, answered `cancelled` or not.
        self.request_closed(&thread.id, id, None);
        self.stop_running_pipeline(&thread.id);

        // Dropping the agent kills it and waits for its process to be reaped.
        drop(released);

        // An analysis merging its reply ends the run itself, once it is done.
        if forced && run.claim_end() {
            // Its exit is not reported, so the snapshot after it is taken here, once nothing
            // can write any more. The run stays live until then, so a send is refused
            // (`TurnRunning`) meanwhile.
            self.settle_worktree(&run, &thread);
            run.record(Entry::Failed {
                error: "stopped: the agent did not stop when asked, so Postil ended it".to_owned(),
            });
        }

        self.forget_deleted_ask(&run, &thread);
        self.end_analysis_thread(&run, &thread);
        self.finish_plan_run(&run);
        (self.notify)();

        result
    }

    /// Answers run `id`'s question `request` (its number, as the log gives it) with the form's
    /// values, or with `None` to skip it.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchRequest`] when the run's agent is not running in this window, and as
    /// [`Agent::answer_question`].
    pub(crate) fn reply(
        &self,
        id: &str,
        request: usize,
        content: Option<serde_json::Map<String, Value>>,
    ) -> Result<()> {
        let mut slots = self.slots();
        let Some(Slot {
            run: Some(run),
            agent: Held::Ready { agent, .. },
            ..
        }) = slots.live_slot(id)
        else {
            return Err(Error::NoSuchRequest);
        };

        let reply = match &content {
            Some(content) => ElicitationReply::Accept {
                content: content.clone(),
            },
            None => ElicitationReply::Decline,
        };
        agent.answer_question(request, &reply)?;
        run.record(Entry::Reply { request, content });

        self.request_answered(slots, id, request);

        Ok(())
    }

    /// Tells the page, and the request callback, that request `request` of run `id` was
    /// answered. Takes `slots` to let them go first: neither is told with them held.
    fn request_answered(&self, mut slots: MutexGuard<'_, Slots>, id: &str, request: usize) {
        let thread = slots.live_slot(id).map(|slot| slot.thread.id.clone());
        drop(slots);
        (self.notify)();
        if let Some(thread) = thread {
            self.request_closed(&thread, id, Some(request));
        }
    }

    /// Answers run `id`'s permission request `request` (its number, as the log gives it) with
    /// the option `option`.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchRequest`] when the run's agent is not running in this window, and as
    /// [`Agent::answer_permission`], which keeps the table of open requests.
    pub(crate) fn answer(&self, id: &str, request: usize, option: &str) -> Result<()> {
        let mut slots = self.slots();
        let Some(Slot {
            run: Some(run),
            agent: Held::Ready { agent, .. },
            ..
        }) = slots.live_slot(id)
        else {
            return Err(Error::NoSuchRequest);
        };
        // Marked before it is sent: the agent may end its turn on it at once
        // (`RunState::stopped_on_refusal`).
        run.state().answered_by_engineer.insert(request);

        // The agent checks the option against what it offered; only an accepted answer is
        // logged, so a refused one can be made again.
        agent.answer_permission(request, option)?;
        run.record(Entry::Answer {
            request,
            option: Some(option.to_owned()),
        });

        self.request_answered(slots, id, request);

        Ok(())
    }

    /// The latest run, with the entries from number `after` on, and its notes and prompt only
    /// when `after` is 0: this window's latest run, or the newest readable log on disk when
    /// this window has run nothing yet. `None` when there is no run.
    ///
    /// # Errors
    ///
    /// [`Error::ReadRun`] when the runs directory cannot be listed.
    pub(crate) fn view(&self, after: usize) -> Result<Option<RunView>> {
        let own = self.slots().latest.clone();
        let run = match own {
            Some(run) => Some(run),
            None => self.latest_on_disk()?,
        };

        Ok(run.map(|run| run.view(after)))
    }

    /// How full each thread's agent session's context window is, for the threads whose agent
    /// runs with a session a follow-up would go on in ([`Slot::session_run`]) and has reported
    /// its window: the page reads this again on every change, so a fill goes with its agent.
    pub(crate) fn contexts(&self) -> Vec<ThreadContext> {
        let mut contexts: Vec<ThreadContext> = self
            .slots()
            .by_thread
            .iter()
            .filter_map(|(thread, slot)| {
                let run = slot.session_run()?;
                let ContextFill { used, size } = run.context()?;
                Some(ThreadContext {
                    thread: thread.clone(),
                    run: run.state().header.id.clone(),
                    used,
                    size,
                })
            })
            .collect();
        contexts.sort_by_key(|context| run_number(&context.thread));
        contexts
    }

    /// [`Run::latest`], read again only when a log from the newest down to the one it found
    /// has changed, or a newer one has come.
    fn latest_on_disk(&self) -> Result<Option<Arc<Run>>> {
        let dir = self.repo.runs_dir();
        let mut cache = lock(&self.latest_on_disk);
        if let Some(cached) = cache.as_ref() {
            let floor = cached.stamps.last().map_or(0, |stamp| stamp.0);
            if log_stamps(&dir, floor).is_some_and(|now| now == cached.stamps) {
                return Ok(cached.run.clone());
            }
        }

        // Every log stamped before the read and again after it: the read is kept only when
        // none it depends on changed meanwhile, else the next view reads again.
        let before = log_stamps(&dir, 0);
        let run = Run::latest(&dir)?.map(Arc::new);
        let floor = run
            .as_ref()
            .and_then(|run| run_number(&run.state().header.id))
            .unwrap_or(0);
        let after = log_stamps(&dir, floor);
        *cache = before
            .map(|stamps| {
                stamps
                    .into_iter()
                    .filter(|stamp| stamp.0 >= floor)
                    .collect::<Vec<_>>()
            })
            .zip(after)
            .filter(|(before, after)| before == after)
            .map(|(_, stamps)| LatestOnDisk {
                stamps,
                run: run.clone(),
            });

        Ok(run)
    }

    /// The run `id` (`R2`), with the entries from number `after` on, and its notes and prompt
    /// only when `after` is 0: this window's when it is one of its threads' latest, else the
    /// run as its log on disk has it.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `id` is not of the form `R<number>`; [`Error::NoSuchRun`]
    /// when its log is missing or cannot be read.
    pub(crate) fn view_of(&self, id: &str, after: usize) -> Result<RunView> {
        Ok(self.run_by_id(id)?.view(after))
    }

    /// What team memory is recalled for in the dialog of the thread that ends with run `id`
    /// (docs/review-assist.md, "Postil shows memory"): the files its runs edited, then what it
    /// was asked, its first prompt without the fixed words every prompt of notes starts with,
    /// and each follow-up. Takes no lock that outlives the call: the caller then waits on
    /// memory with none held.
    ///
    /// # Errors
    ///
    /// As [`Runner::view_of`].
    pub(crate) fn recall_query(&self, id: &str) -> Result<String> {
        let thread = self.thread(id)?;
        let mut text = edited_once(&thread).join("\n");
        for run in &thread {
            let state = run.state();
            let prompt = state.header.prompt.as_str();
            let asked = match &state.header.follow_up {
                Some(follow_up) => follow_up.text.as_str(),
                None => notes_asked(prompt),
            };

            text.push_str("\n\n");
            text.push_str(asked.trim());
        }

        Ok(text.trim().to_owned())
    }

    /// This window's runs under way, oldest first, each as `(run id, thread id)`: the page
    /// follows each, and tells by its thread what it holds back.
    pub(crate) fn live(&self) -> Vec<(String, String)> {
        let mut live: Vec<(String, String)> = self
            .slots()
            .by_thread
            .iter()
            .filter_map(|(thread, slot)| Some((thread, slot.run.as_ref()?)))
            .filter_map(|(thread, run)| {
                let state = run.state();
                state
                    .live()
                    .then(|| (state.header.id.clone(), thread.clone()))
            })
            .collect();
        live.sort_by_key(|(id, _)| run_number(id));
        live
    }

    /// What the runs from `from` to `to` changed (docs/design.md, "The changes view"): the
    /// diff from the snapshot taken before `from` to the one taken after `to`. A run that has
    /// none after it (it is under way, ended before its agent took the turn, or its snapshot
    /// failed) is compared with the files as they are now, and `after` is `None`: the diff
    /// may then hold changes made since.
    ///
    /// # Errors
    ///
    /// As [`Runner::view_of`] for both runs; [`Error::BadRequest`] when `from` has no snapshot
    /// before it (a run that only reads takes none, or its snapshot failed, which its log says)
    /// or `to` is older than `from`; and the errors of [`Repo::snapshot`] and [`Repo::diff`].
    pub(crate) fn changes(&self, from: &str, to: &str) -> Result<Changes> {
        let (first, last) = (self.run_by_id(from)?, self.run_by_id(to)?);

        if run_number(to) < run_number(from) {
            return Err(Error::BadRequest(format!("{to} is older than {from}")));
        }

        let before = first
            .state()
            .snapshot(Point::Before)
            .map(str::to_owned)
            .ok_or_else(|| {
                Error::BadRequest(format!(
                    "{from} has no snapshot from before it: it only read, or its log says why \
                     one could not be taken"
                ))
            })?;

        let after = last.state().snapshot(Point::After).map(str::to_owned);
        let now = match &after {
            Some(after) => after.clone(),
            None => self.files_now(&last)?,
        };
        let diff = self.repo.diff(&before, &now)?;

        Ok(Changes {
            before,
            after,
            diff,
        })
    }

    /// A snapshot of the files `run` works on as they are now ([`Repo::snapshot`]): its
    /// thread's worktree. A run whose thread was forgotten, which also has no snapshot after
    /// it, is compared with the engineer's files: accepted, as it takes a failed commit and a
    /// deleted log together, and the view says it compares with the files as they are.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when the thread's worktree is gone, and as [`Runner::thread_of`]
    /// and [`Repo::snapshot`].
    fn files_now(&self, run: &Run) -> Result<String> {
        match self.thread_of(run)? {
            None => self.repo.snapshot(),
            Some(thread) if thread.state == State::Open && thread.path.is_dir() => {
                let home = self.home.as_deref().ok_or(Error::NoHome)?;
                thread::open(&self.repo, home, &thread)?.snapshot()
            }
            Some(thread) => Err(Error::BadRequest(format!(
                "{} has no snapshot after it, and the worktree of its thread {} is gone",
                run.state().header.id,
                thread.id
            ))),
        }
    }

    /// The thread run `run` belongs to: its own for a run of notes, the reviewed run's for a
    /// review stage, the first run's for a follow-up, and for a memory draft that of the turn
    /// it drafts after. `None` for a run whose thread was forgotten.
    ///
    /// # Errors
    ///
    /// As [`Runner::thread`] for a follow-up and a memory draft, and as [`thread::find`].
    fn thread_of(&self, run: &Run) -> Result<Option<Thread>> {
        // The run that leads to the thread, and whether it is a turn to walk back from.
        let (of, is_turn) = {
            let state = run.state();
            let header = &state.header;
            if let Some(stage) = &header.review {
                (stage.of.clone(), false)
            } else if let Some(remember) = &header.remember {
                (remember.of.clone(), true)
            } else if let Some(follow_up) = &header.follow_up {
                (follow_up.of.clone(), true)
            } else {
                (header.id.clone(), false)
            }
        };
        let first = if is_turn {
            self.root_run_id(&of)?
        } else {
            self.thread_of_first_run(of)
        };

        thread::find(&self.repo, &first)
    }

    /// The id of the thread of `run`, a run that follows up none: its pipeline's thread when it
    /// is a stage of one ([`Runner::thread_of_pipeline_run`]), else its own. A follow-up is
    /// walked back first ([`Runner::root_run_id`]).
    fn thread_of_first_run(&self, run: String) -> String {
        self.thread_of_pipeline_run(&run).unwrap_or(run)
    }

    /// Walks `header.follow_up.of` backwards using header-only reads to find the thread's first
    /// run id without parsing full `.jsonl` logs.
    fn root_run_id(&self, start: &str) -> Result<String> {
        let mut current = start.to_owned();
        let mut seen = HashSet::new();
        while seen.insert(current.clone()) {
            let header = self.header_by_id(&current)?;
            match header.follow_up {
                Some(follow_up) => current = follow_up.of,
                None => {
                    return Ok(self.thread_of_first_run(header.id));
                }
            }
        }

        Ok(current)
    }

    /// The name of the agent that ran run `id`: a follow-up goes to it.
    ///
    /// # Errors
    ///
    /// As [`Runner::view_of`].
    pub(crate) fn agent_of(&self, id: &str) -> Result<String> {
        Ok(self.header_by_id(id)?.agent)
    }

    /// The ids of the runs on disk, newest first: `["R3", "R2", "R1"]`.
    ///
    /// # Errors
    ///
    /// [`Error::ReadRun`] when the runs directory cannot be listed.
    pub(crate) fn ids(&self) -> Result<Vec<String>> {
        let dir = self.repo.runs_dir();
        let mut numbers = run_numbers(&dir).map_err(cannot_read(&dir))?;
        numbers.sort_unstable_by(|a, b| b.cmp(a));

        Ok(numbers
            .into_iter()
            .map(|number| format!("R{number}"))
            .collect())
    }

    /// Lightweight summaries of every run on disk, newest first, for `GET /api/runs`'s `index`.
    /// Live runs read directly from memory; finished runs on disk are cached by `(modified, len)`
    /// so repeated syncs only `stat` unchanged logs.
    ///
    /// # Errors
    ///
    /// [`Error::ReadRun`] when the runs directory cannot be listed.
    pub(crate) fn index(&self) -> Result<Vec<RunIndexEntry>> {
        let ids = self.ids()?;
        let in_memory: HashMap<String, Arc<Run>> = self
            .slots()
            .by_thread
            .values()
            .filter_map(|slot| slot.run.as_ref())
            .map(|run| (run.state().header.id.clone(), Arc::clone(run)))
            .collect();

        let dir = self.repo.runs_dir();
        let valid: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let cached_hits: HashMap<String, CachedSummary> = {
            let mut cache = lock(&self.index_cache);
            cache.retain(|id, _| valid.contains(id.as_str()));
            cache.clone()
        };

        let mut entries = Vec::with_capacity(ids.len());
        let mut newly_cached = Vec::new();
        for id in ids {
            if let Some(run) = in_memory.get(&id) {
                entries.push(run.summary());
                continue;
            }

            let path = log_file(&dir, &id);
            let meta = match fs::metadata(&path) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    entries.push(unreadable_summary(
                        id,
                        format!("it cannot be read ({error})"),
                    ));
                    continue;
                }
            };
            let len = meta.len();
            let modified = meta.modified().ok();
            if let Some(hit) = cached_hits.get(&id)
                && hit.len == len
                && hit.modified == modified
            {
                entries.push(hit.entry.clone());
                continue;
            }

            let (entry, cacheable) = match read_summary(&path) {
                Ok(entry) => (entry, true),
                Err(_) if !path.exists() => continue,
                Err(problem) => (unreadable_summary(id.clone(), problem), len > 0),
            };
            if cacheable {
                newly_cached.push((
                    id,
                    CachedSummary {
                        modified,
                        len,
                        entry: entry.clone(),
                    },
                ));
            }

            entries.push(entry);
        }

        if !newly_cached.is_empty() {
            lock(&self.index_cache).extend(newly_cached);
        }

        Ok(entries)
    }

    /// Whether thread `id` is busy in this window ([`Slot::busy`]), or runs a pipeline between
    /// two stages, whose next one starts with no request ([`Runner::runs_pipeline_in`]), or one
    /// that may go on from the answer being taken in ([`Runner::taking_answer`]). The
    /// slots are let go here before the pipelines are asked. Where the two locks are held
    /// together (a launch that fails its pipeline's stage, [`Runner::fail_pipeline_run`]),
    /// the slots are taken first: nothing may take the slots while it holds the pipelines.
    fn thread_busy(&self, id: &str) -> bool {
        let busy = self.slots().by_thread.get(id).is_some_and(Slot::busy);
        busy || self.takes_answer(id) || self.runs_pipeline_in(id)
    }

    /// Whether this window has a run under way, a review between two stages, whose next
    /// stage starts with no request from the page, an answer to a decision being taken in, which
    /// may start one too, or a pull request being opened. Closing the
    /// project does not stop an opening: it finishes and records its URL.
    pub(crate) fn busy(&self) -> bool {
        // The slots are let go before `pull_work` is taken: the two are never held together.
        let running = self.slots().busy();
        running
            || self.taking_any_answer()
            || self.opening_pull_request()
            || self.has_running_pipeline()
    }

    /// Refuses every run from now on when this window has nothing under way
    /// ([`Runner::busy`]), no check of the engineer's own work and no pipeline waiting at
    /// its Plan Gate, and says whether it did: the caller closes the project then. A
    /// request may hold this runner from before the project was switched away from or put
    /// out of the background pool, and start a run after a check made apart from the close:
    /// the close would kill that run unasked. The slots are checked and sealed under one
    /// lock, the one every run starts under ([`Runner::launch`]), so such a run is either
    /// seen here, and the project kept, or refused. The pull requests are asked first,
    /// their lock never held with the slots': a pipeline started after its check launches
    /// its first stage the same way.
    pub(crate) fn seal_if_idle(&self) -> bool {
        if self.opening_pull_request() || self.checks_own_work() || self.has_active_pipeline() {
            return false;
        }

        // The pipelines are asked again: an answer taken in since may have set one going, and is
        // no longer being taken in by then.
        let mut slots = self.slots();
        if slots.busy() || self.taking_any_answer() || self.has_active_pipeline() {
            return false;
        }

        slots.closed = true;

        true
    }

    /// How many of the pipelines this runner holds have an agent at work, counted without
    /// cloning them as [`Runner::pipelines`] does. One stopped at its Plan Gate is not among
    /// them: it is active still, and owns its item, but nothing runs until the engineer
    /// answers.
    pub(crate) fn running_pipeline_count(&self) -> usize {
        lock(&self.pipelines)
            .values()
            .filter(|pipeline| pipeline.status == pipeline::PipelineStatus::Running)
            .count()
    }

    /// The items whose pipelines wait at their Plan Gate for the engineer, by number, as the
    /// file has them now: another window may have answered one.
    pub(crate) fn items_at_gate(&self) -> Vec<(crate::lane::WorkKind, u64)> {
        self.follow_pipelines();

        let mut items: Vec<_> = lock(&self.pipelines)
            .values()
            .filter(|pipeline| pipeline.status == pipeline::PipelineStatus::AwaitingGate)
            .map(|pipeline| (pipeline.kind, pipeline.number))
            .collect();
        items.sort_unstable_by_key(|&(_, number)| number);

        items
    }

    /// Stops every agent, running or starting, and ignores anything they would still report:
    /// the project is closing, or the app quits. A run under way ends as failed, saying so, so
    /// it does not read as another window's.
    pub(crate) fn close(&self) {
        let mut released = Vec::new();
        let mut runs = Vec::new();
        {
            let mut slots = self.slots();
            slots.closed = true;
            for slot in slots.by_thread.values_mut() {
                slot.chain = None;
                // A run whose worktree git is still checking out is left to the start thread,
                // which ends it once git is done: ending it here would release the thread's
                // lock that keeps every window out of the half-made worktree, and a commit
                // there would take a half checkout.
                if let Some(run) = slot.run.clone().filter(|_| !slot.making) {
                    runs.push((run, slot.thread.clone()));
                }
                released.push(slot.release());
            }
        }

        // The agents are gone first, so nothing they report lands after the end. `closed`
        // drops their events anyway. Stop pipelines before the synchronous git cleanup loop so
        // an in-flight `TurnEnded` callback cannot advance a pipeline while closing.
        drop(released);
        lock(&self.checks).close();
        self.stop_own_checks();
        self.stop_all_pipelines();

        // Their runs end here, with no turn's end or Stop to close what they asked: what
        // the engineer was told of waits for nobody any more (issue #286).
        self.close_all_requests();
        for (run, thread) in runs {
            // A panic over one run leaves the others to be ended.
            drop(panics::catch(|| self.end_closed_run(&run, &thread)));
        }
    }

    /// Ends `run`, of `thread`, whose agent [`Runner::close`] let go.
    fn end_closed_run(&self, run: &Run, thread: &Thread) {
        // An analysis merging its reply ends the run itself, as a forced Stop leaves it, and
        // ends its thread then.
        let aborted = run.claim_end();
        if aborted {
            // As a forced Stop does: the agent's exit is not reported, so the snapshot after the
            // run is taken here, or its changes view would stay empty. It runs `git add` on the
            // request thread, quitting included.
            self.settle_worktree(run, thread);
            run.record(Entry::Failed {
                error: "stopped: Postil closed the project while it ran".to_owned(),
            });
        }

        self.finish_aborted_run(run, thread, aborted);
    }

    /// Completes cleanup for a run that ended on close or failed startup: finishes any
    /// analysis/planning callbacks and removes an empty aborted worktree for standalone threads.
    fn finish_aborted_run(&self, run: &Run, thread: &Thread, clean_empty: bool) {
        self.end_analysis_thread(run, thread);
        self.finish_plan_run(run);
        if !clean_empty {
            return;
        }

        let cleanable = {
            let state = run.state();
            !state.live()
                && state.header.id == thread.id
                && state.header.analysis.is_none()
                && state.header.plan.is_none()
        };
        if cleanable {
            self.cleanup_aborted_empty_thread(thread);
        }
    }

    fn slots(&self) -> MutexGuard<'_, Slots> {
        lock(&self.slots)
    }

    fn usage_sink(&self) -> Option<LedgerSink> {
        self.usage_file.as_ref().map(|file| LedgerSink {
            file: file.clone(),
            repo: self.repo.root().to_string_lossy().into_owned(),
        })
    }
}

/// The gate of [`Runner::hold_merge`] and [`Runner::hold_kept_launch`]: what opens it, and
/// where the launch or the merge held there says so.
#[cfg(test)]
#[derive(Debug)]
struct MergeGate {
    gate: std::sync::mpsc::Receiver<()>,
    held: std::sync::mpsc::Sender<()>,
}

#[cfg(test)]
impl MergeGate {
    /// Sets a gate in `place`. Returns the sender that opens it, and the receiver that gets a
    /// message once something waits there.
    fn set(
        place: &Mutex<Option<Self>>,
    ) -> (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
        let (release, gate) = std::sync::mpsc::channel();
        let (held, reached) = std::sync::mpsc::channel();
        *lock(place) = Some(Self { gate, held });

        (release, reached)
    }

    /// Waits at the gate in `place`, if any, and takes it away.
    fn pass(place: &Mutex<Option<Self>>) {
        let gate = lock(place).take();
        if let Some(Self { gate, held }) = gate {
            // The test may have stopped waiting, or dropped its sender: both let it go on.
            held.send(()).ok();
            gate.recv().ok();
        }
    }
}

#[cfg(test)]
impl Runner {
    /// Whether a review is under way: decided as each stage ends, before its end is logged.
    pub(crate) fn reviewing(&self) -> bool {
        self.slots()
            .by_thread
            .values()
            .any(|slot| slot.chain.is_some())
    }

    /// Holds the next review stage after the current one ends, until the returned sender
    /// sends or is dropped. Once: the stage after it starts as usual.
    pub(crate) fn hold_next_stage(&self) -> std::sync::mpsc::Sender<()> {
        let (release, gate) = std::sync::mpsc::channel();
        *lock(&self.next_stage_gate) = Some(gate);
        release
    }

    /// Waits at the gate [`Runner::hold_next_stage`] set, if any.
    fn pass_next_stage_gate(&self) {
        let gate = lock(&self.next_stage_gate).take();
        if let Some(gate) = gate {
            // A dropped sender lets the stage go as well.
            gate.recv().ok();
        }
    }

    /// Holds the next worktree's making, before `git worktree add`, until the returned sender
    /// sends or is dropped. Once.
    pub(crate) fn hold_making(&self) -> std::sync::mpsc::Sender<()> {
        let (release, gate) = std::sync::mpsc::channel();
        *lock(&self.making_gate) = Some(gate);
        release
    }

    /// Holds the next analysis merge once it claimed the run's end, until the returned sender
    /// sends or is dropped; the returned receiver gets a message once the merge is held. Once.
    pub(crate) fn hold_merge(
        &self,
    ) -> (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
        MergeGate::set(&self.merge_gate)
    }

    /// Waits at the gate [`Runner::hold_merge`] set, if any.
    fn pass_merge_gate(&self) {
        MergeGate::pass(&self.merge_gate);
    }

    /// Holds the next launch for a kept agent before it looks again whether the agent is
    /// there, until the returned sender sends or is dropped; the returned receiver gets a
    /// message once the launch is held. Once.
    pub(crate) fn hold_kept_launch(
        &self,
    ) -> (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
        MergeGate::set(&self.kept_gate)
    }

    /// Waits at the gate [`Runner::hold_kept_launch`] set, if any.
    fn pass_kept_gate(&self) {
        MergeGate::pass(&self.kept_gate);
    }

    /// Lets go of the agents `thread` holds, parked author and all, as making room for another
    /// thread would: the next run in it finds none kept.
    pub(crate) fn let_thread_agents_go(&self, thread: &str) {
        let released = self.slots().by_thread.get_mut(thread).map(Slot::release);
        drop(released);
    }

    /// Waits at the gate [`Runner::hold_making`] set, if any.
    fn pass_making_gate(&self) {
        let gate = lock(&self.making_gate).take();
        if let Some(gate) = gate {
            // A dropped sender lets the making go as well.
            gate.recv().ok();
        }
    }

    /// Has the next pass of the place `at` panic: `request`, `launch`, `start`,
    /// `event`, `turn end`, `undo`, `snapshot` or `stage end`.
    pub(crate) fn panic_next(&self, at: &'static str) {
        *lock(&self.panic_at) = Some(at);
    }

    /// Panics when [`Runner::panic_next`] asked for it here.
    pub(crate) fn panic_if(&self, at: &'static str) {
        let asked = lock(&self.panic_at).take_if(|asked| *asked == at);
        assert!(asked.is_none(), "a test's panic at {at}");
    }

    /// Moves every live run's first Stop back by [`FORCE_AFTER`], so a test can force a stop
    /// without waiting that long.
    pub(crate) fn backdate_stop(&self) {
        let slots = self.slots();
        for run in slots
            .by_thread
            .values()
            .filter_map(|slot| slot.run.as_ref())
        {
            let mut state = run.state();
            state.cancel_asked = state.cancel_asked.map(|at| {
                at.checked_sub(FORCE_AFTER)
                    .expect("the monotonic clock has run longer than FORCE_AFTER")
            });
        }
    }
}

/// The run a launch is starting ([`Runner::launch`]), of thread `id`.
struct Launching {
    run: Arc<Run>,
    id: String,
    /// The thread's record, once it is placed.
    thread: Option<Thread>,
}

impl fmt::Debug for Runner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Runner")
            .field("root", &self.repo.root())
            .field("slots", &*self.slots())
            .finish_non_exhaustive()
    }
}

/// Refuses a final review of lane `id` unless it is done.
fn refuse_unfinished(id: &str, status: pipeline::PipelineStatus) -> Result<()> {
    if status == pipeline::PipelineStatus::Completed {
        return Ok(());
    }

    Err(Error::BadRequest(format!(
        "{id} is {}: finish it before starting a final review",
        status.label()
    )))
}

/// The [`Error::NoSuchRun`] of run `id`, with what is wrong with its log.
fn no_such_run(id: &str) -> impl FnOnce(String) -> Error {
    |problem| Error::NoSuchRun {
        id: id.to_owned(),
        problem,
    }
}

/// The notes of `followed`, run `of`, which a follow-up of it carries.
///
/// # Errors
///
/// [`Error::BadRequest`] when it is a review, an analysis or a memory draft: none is a turn a
/// follow-up goes on from.
fn followed_notes(of: &str, followed: &Run) -> Result<Vec<String>> {
    let state = followed.state();
    if state.header.review.is_some() {
        return Err(Error::BadRequest(format!(
            "{of} is a review: follow up the run it reviews"
        )));
    }

    // Its thread ended with it, and a follow-up would merge nothing.
    if state.header.analysis.is_some() {
        return Err(Error::BadRequest(format!(
            "{of} is an analysis: analyze again to go on"
        )));
    }

    // A draft is no turn of its thread: a follow-up of it would start a thread whose
    // history is the draft alone.
    if let Some(remember) = &state.header.remember {
        return Err(Error::BadRequest(format!(
            "{of} is a memory draft: follow up {}",
            remember.of
        )));
    }

    Ok(state.header.notes.clone())
}

#[cfg(test)]
mod tests;
