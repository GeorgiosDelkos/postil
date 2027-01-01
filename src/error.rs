//! The crate's error type.

use std::fmt;
use std::fs::TryLockError;
use std::io;
use std::path::PathBuf;

use crate::acp::AUTH_REQUIRED;
use crate::files;

/// A specialized `Result` for this crate.
pub(crate) type Result<T> = std::result::Result<T, Error>;

/// How many offered models [`Error::ModelNotOffered`] names before it counts the rest.
/// Arbitrary: enough to see the kind of id the agent now uses, short enough for one line of
/// the run card (agy offered 11 on 2026-11-26).
const MODELS_LISTED: usize = 8;

/// Why opening the repository or the window failed, why a file could not be shown, or why
/// the notes could not be read or saved.
#[derive(Debug)]
pub enum Error {
    /// The `git` binary could not be started.
    SpawnGit(io::Error),
    /// A `git` command exited with a failure.
    Git {
        /// The arguments `git` was run with.
        command: String,
        /// What `git` wrote to standard error.
        stderr: String,
    },
    /// The page asked for a path that is not a plain relative path inside the repository, or
    /// one in git's own `.git`.
    OutsideRepository {
        /// The path as the page sent it.
        path: String,
    },
    /// A file in the repository could not be read as UTF-8 text.
    Read {
        /// The file's path on disk.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// A file is too large to show: over 20 MB, the limit in `repo.rs`.
    FileTooLarge {
        /// The file's path on disk.
        path: PathBuf,
        /// Its size on disk, in bytes; the limit plus one when it cannot be measured.
        bytes: u64,
    },
    /// The syntax highlighter failed on a file.
    Highlight {
        /// The file's path in the repository, as the page asked for it.
        path: String,
        /// What the highlighter reported.
        source: tree_sitter_highlight::Error,
    },
    /// The operating system refused to create the window.
    Window(tao::error::OsError),
    /// The system webview could not be created.
    Webview(wry::Error),
    /// The thread that answers the page's requests could not be started.
    SpawnWorker(io::Error),
    /// The editor a file was to open in could not be started.
    OpenEditor(io::Error),
    /// The window was closed before the benchmark page reported its measurements.
    BenchInterrupted,
    /// No display to put the window on: started over SSH, or in a sandbox, a launch daemon or
    /// another context without a window server.
    NoScreen,
    /// The benchmark did not report within its limit (the window never painted, for one).
    BenchTimedOut {
        /// The limit, in seconds.
        limit: u64,
    },
    /// The page sent a request this process cannot read; the text says why.
    BadRequest(String),
    /// No note has the id the page named; another window or a hand edit removed it.
    NoSuchNote {
        /// The id as the page sent it.
        id: String,
    },
    /// The page asked for something that needs an open project, and none is open.
    NoProject,
    /// The page asked for something in a project that is no longer the open one: another
    /// opened since it asked (a save sent late, as a project changes).
    ProjectChanged,
    /// A request came in as what would serve it closes: the window, or a project's runner.
    /// A conflict with that state, not a bad request: the same one is fine in another window.
    /// The text names what is closing, `the window`.
    Closing(&'static str),
    /// The path given to open is not a directory.
    NotAFolder {
        /// The path as given.
        path: PathBuf,
    },
    /// The directory given to open is not inside a git working tree.
    NotARepository {
        /// The directory as given.
        path: PathBuf,
    },
    /// The directory given to open is the home folder or the root and not in a repository:
    /// too broad to make one.
    TooBroad {
        /// The directory as given.
        path: PathBuf,
    },
    /// The list of recent projects could not be written.
    WriteRecent {
        /// The list's path.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// The home directory, which holds the app's configuration, is not known.
    NoHome,
    /// The page asked for a note that cannot be made; the text says why.
    InvalidNote(String),
    /// The lines the page showed for a new note are no longer where it showed them, and are
    /// not at exactly one other place in the file.
    NoteTextChanged {
        /// The file the note was written on, relative to the repository root.
        path: String,
    },
    /// A record file (the review file, the analysis file) exists but could not be read.
    ReadRecord {
        /// Which record.
        record: Record,
        /// The file's path.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// A record file is not JSON of the expected shape.
    ParseRecord {
        /// Which record.
        record: Record,
        /// The file's path.
        path: PathBuf,
        /// What the JSON parser reported, with the line and column.
        source: serde_json::Error,
    },
    /// A record file parses but breaks a rule of its format.
    InvalidRecord {
        /// Which record.
        record: Record,
        /// The file's path.
        path: PathBuf,
        /// Which rule, and where.
        problem: String,
    },
    /// A record file, or its lock file, could not be written.
    WriteRecord {
        /// Which record.
        record: Record,
        /// The file's path, or its lock file's.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// Another writer (a window, a run, a script) held the lock of a record (the review file,
    /// the analysis file, the threads record) for as long as a change waits for it.
    RecordLocked {
        /// Which file the change was for.
        record: Record,
        /// The lock file's path.
        path: PathBuf,
        /// How long the change waited, in seconds.
        seconds: u64,
    },
    /// The analysis file could not be moved to the Trash (Start over).
    TrashAnalysis {
        /// The analysis file's path.
        path: PathBuf,
        /// Foundation's reason, as an I/O error.
        source: io::Error,
    },
    /// An analysis run was refused before a thread was made: the analyzer is not installed,
    /// or an analysis of this window is under way. The text says which.
    AnalysisRefused(String),
    /// A diagram was asked for by an id the analysis does not hold.
    NoSuchDiagram {
        /// The id asked for, `D3`.
        id: String,
    },
    /// The page sent settings that break a rule (`settings.rs`); the text says which.
    InvalidSettings(String),
    /// A check for an update, or its install, failed or was refused (`update.rs`); the text
    /// says why. The installed app is as it was.
    Update(String),
    /// The settings file on disk cannot be used, so saving over it is refused until it is
    /// reset.
    /// The text says why, naming the file.
    SettingsLocked(String),
    /// The settings file changed after the page read it (another window, or a hand edit).
    SettingsChanged,
    /// Team memory was turned on while hippius-mem is not ready (`memory.rs`); the text says
    /// why.
    MemoryNotReady(String),
    /// A hippius-mem set up or check was asked for while a set up runs.
    MemorySetupRunning,
    /// A memory write was asked for while the memory thread's queue holds nothing it may drop
    /// (`memory.rs`, `Calls::enqueue`).
    MemoryBusy,
    /// The thread that checks or sets up hippius-mem could not start.
    StartMemory(io::Error),
    /// The settings file could not be written.
    WriteSettings {
        /// The settings file's path.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// The pane widths could not be saved.
    WriteLayout {
        /// The layout file's path.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// The engineer's unsent words could not be kept.
    WriteKept {
        /// The file's path.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// An agent's program is not on the search path.
    AgentNotFound {
        /// The program as the agent's command names it.
        program: String,
    },
    /// An agent's process could not be started, or the threads around it could not.
    StartAgent {
        /// The agent's command.
        command: String,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// An agent did not answer a start-up request in time.
    AgentSilent {
        /// The ACP method it did not answer.
        step: &'static str,
        /// How long the app waited.
        seconds: u64,
    },
    /// An agent's process ended.
    AgentExited {
        /// The end of what it wrote to standard error.
        stderr: String,
    },
    /// An agent answered a request with an error.
    AgentRefused {
        /// The ACP method it refused.
        step: &'static str,
        /// The JSON-RPC error code.
        code: i64,
        /// The agent's message.
        message: String,
    },
    /// An agent speaks another protocol version or replied in a shape the app cannot read;
    /// the text says which.
    AgentProtocol(String),
    /// Postil's own code panicked as it worked ([`crate::log_panics`]): what to tell of it.
    Internal(String),
    /// An agent Postil does not start in this repository: it could not be made to ask for its
    /// tool calls there, or to keep the repository's code out. A follow-up is refused as the
    /// run was until the engineer fixes why: the run's log says so (`run/start.rs`), and its
    /// follow-up box warns.
    AgentNotStarted {
        /// The agent's name.
        agent: &'static str,
        /// Why it is not started, and what the engineer can do.
        why: String,
    },
    /// The settings choose a model the agent does not offer (any more): an agent update can
    /// drop a model id, and running another model instead would go unnoticed.
    ModelNotOffered {
        /// The model the settings choose.
        model: String,
        /// The models the agent offers, in its order.
        offered: Vec<String>,
    },
    /// An agent exited, or fell silent, as its session's effort was set. No run fails for it:
    /// a new process of the agent is started without that effort.
    EffortNotSet {
        /// The level asked for.
        level: String,
        /// What the agent did, as an error message says it.
        why: String,
    },
    /// The settings choose a model for an agent that offers no model choice.
    ModelNotChoosable {
        /// The model the settings choose.
        model: String,
    },
    /// A run log could not be created or written.
    WriteRun {
        /// The log, or its directory.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// The working tree's tracked changes could not be read into the index a three-way apply
    /// merges through (a file git cannot read, a clean filter that failed): nothing was
    /// applied, and the thread's patch is not at fault.
    ReadWorkingTree {
        /// What git said.
        stderr: String,
    },
    /// The git index could not be copied to the index a snapshot of the working tree is
    /// written through.
    CopyIndex {
        /// The real index.
        from: PathBuf,
        /// Postil's snapshot index.
        to: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// The open folders of the file list could not be saved.
    WriteFolders {
        /// `folders.json`.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// A pipeline request that its pipeline's state rules out now: not at its gate, already
    /// running, another pipeline active for the same item, or stopped meanwhile. Also an edit of
    /// a plan that changed since it began. The text says which.
    PipelineConflict(String),
    /// GitHub took the merge of the pull request the text names, and has not merged it: it waits
    /// in its base branch's merge queue.
    MergeWaits(String),
    /// A pipeline is already active for the item a start or retry names, in this window or in
    /// the pipelines file (another window's). The text names it. Autopilot reads this as a
    /// launch to skip, not a failure.
    PipelineActive(String),
    /// This window could not take its owner lock on the repository's pipelines for now:
    /// another window was looking at it. A pipeline it started would read as gone to others.
    PipelineOwnerBusy,
    /// A review of pull request `number` was posted, but the pipeline that made it could not
    /// record so: sent again, it would be posted twice.
    ReviewNotRecorded {
        /// The pull request.
        number: u64,
    },
    /// Apply wrote thread `thread`'s changes into the working tree, and then the thread could
    /// not be recorded applied (`source`): it stays open, and applied again, its changes would
    /// conflict with themselves.
    AppliedNotRecorded {
        /// The thread.
        thread: String,
        /// Why the record was not written.
        source: Box<Self>,
    },
    /// A pipeline was named that this project's runner does not have.
    NoSuchPipeline {
        /// The id as asked for.
        id: String,
    },
    /// A commit or tree was named that the repository does not have: never made, or gone
    /// since (a history rewritten and pruned).
    NoSuchCommit {
        /// The id as asked for.
        commit: String,
    },
    /// A pull request's draft review comments were saved by a newer Postil, whose file this
    /// one cannot read: written over, they would be lost.
    NewerPrDrafts {
        /// The pull request's number.
        number: u64,
    },
    /// A pull request's draft review comments could not be saved or cleared.
    WritePrDrafts {
        /// `<git dir>/postil/pr-reviews/PR<n>.json`.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// The usage ledger exists but could not be read.
    ReadUsage {
        /// The ledger file.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// A run log could not be read.
    ReadRun {
        /// The log, or its directory.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// A prompt was sent while the agent's previous turn is still running.
    TurnRunning,
    /// A run, or a thread's end, was asked for while another window holds a lock it takes:
    /// it runs an agent in the thread, ends or forgets the thread, or starts a run.
    RunElsewhere,
    /// A run was asked for while the most runs a repository may have at once are live.
    TooManyRuns {
        /// The threads whose runs are live, in any window.
        live: Vec<String>,
    },
    /// A thread's worktree was to be made while the repository has the most worktrees it may
    /// have, and no idle thread's could be freed.
    TooManyWorktrees {
        /// The most worktrees a repository may have.
        cap: usize,
        /// The threads whose worktrees could not be freed, each with why: `R1 (at work in
        /// another run)`.
        kept: Vec<String>,
    },
    /// A run was to start while the worktrees' volume has less free space than the floor,
    /// after every idle thread's worktree that could be freed was.
    DiskFull {
        /// The bytes free.
        free: u64,
        /// The bytes Postil keeps free.
        floor: u64,
        /// As in [`Error::TooManyWorktrees`].
        kept: Vec<String>,
    },
    /// A pull request was asked for that cannot be opened as the thread stands; the text says
    /// why and what to do.
    PullRequestRefused(String),
    /// git refused a push to a pull request's branch because the branch is not at the commit
    /// the push was leased on: moved on the remote since, or deleted.
    BranchMovedOn {
        /// git's own error, the command and what it wrote, for whoever looks into it.
        git: String,
    },
    /// `gh` is not on the login shell's PATH.
    NoGh,
    /// A `gh` command failed.
    GitHub {
        /// `gh pr create`.
        command: String,
        /// What gh said.
        message: String,
    },
    /// Another project was asked to be opened while the open one has a run or a review under
    /// way, without asking to stop it.
    RunInOpenProject,
    /// A request addressed a repository that is neither the open project nor one the Hub
    /// follows: only those have runners a page may reach (issues #301, #302).
    NotWatched {
        /// The repository as the request named it.
        path: PathBuf,
    },
    /// A permission request or question was answered that is not open: already answered,
    /// withdrawn by the agent, or cancelled.
    NoSuchRequest,
    /// A run was asked for by an id that names no readable run log.
    NoSuchRun {
        /// The id asked for, `R2`.
        id: String,
        /// Why it cannot be shown: no such log, or what is wrong with it.
        problem: String,
    },
    /// Notes were sent in a repository with no commit: a thread starts from one.
    NoCommit,
    /// A thread's worktree, or the folder above it, could not be made or moved, or git's
    /// record of it could not be removed.
    WriteWorktree {
        /// The folder.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// A thread's worktree would sit under a folder whose path holds a colon, which
    /// `GIT_CEILING_DIRECTORIES` cannot name, so git there could search above it.
    ColonInPath {
        /// The worktree's path.
        path: PathBuf,
    },
    /// The record of threads, `threads.json`, cannot be read or parsed.
    ReadThreads {
        /// The file's path.
        path: PathBuf,
        /// What is wrong with it.
        problem: String,
    },
    /// The record of threads, or its lock, cannot be written.
    WriteThreads {
        /// The file's path.
        path: PathBuf,
        /// The underlying I/O error.
        source: io::Error,
    },
    /// A thread's worktree holds changes Postil did not commit, or a commit it did not make,
    /// so ending the thread could lose them.
    ThreadChanged {
        /// The worktree's folder.
        path: PathBuf,
        /// What is there: the changed files, or the unexpected commit.
        found: String,
        /// Whether it is what git ignores and is nowhere else, which no commit there keeps.
        only_here: bool,
    },
    /// A thread's record names a folder outside Postil's worktrees folder for the repository,
    /// or one whose `.git` names no worktree record of it, so Postil does not delete it.
    NotAWorktree {
        /// The folder.
        path: PathBuf,
    },
    /// The git files of a sandboxed thread's worktree are not as git leaves them, so Postil's
    /// git, which no sandbox holds, does not work there.
    WorktreeGitFiles {
        /// The worktree's folder.
        path: PathBuf,
        /// What is not as git leaves it.
        problem: String,
    },
    /// A thread's changes do not fit the engineer's working tree, so none were applied.
    ApplyConflict {
        /// What `git apply` said, naming the files.
        stderr: String,
        /// Whether the thread starts from commits the engineer's branch lacks.
        behind: bool,
    },
}

/// Which of the repository's record files under `.git/postil` an error is about: each tells
/// differently what moving it aside loses, and what a refused write did not save.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record {
    /// The review file, `review.json`: the notes.
    Review,
    /// The analysis file, `analysis.json`: the diagrams.
    Analysis,
    /// The threads record, `threads.json`.
    Threads,
    /// The plans file, `plans.json`.
    Plans,
    /// A pull request's draft review comments file.
    PrDrafts,
}

impl Record {
    /// The error of a lock on this record not taken, naming `path`: held by another process for
    /// all of [`files::LOCK_WAIT`], or not created or locked.
    pub(crate) fn not_locked(self, path: PathBuf, error: TryLockError) -> Error {
        match error {
            TryLockError::WouldBlock => Error::RecordLocked {
                record: self,
                path,
                seconds: files::LOCK_WAIT.as_secs(),
            },
            TryLockError::Error(source) => Error::WriteRecord {
                record: self,
                path,
                source,
            },
        }
    }

    /// What moving the file aside starts with, after "move it aside to".
    fn fallback(self) -> &'static str {
        match self {
            Self::Review => "start with no notes",
            Self::Analysis => "start over",
            Self::Threads => "clear the thread list",
            Self::Plans => "start with no plans",
            Self::PrDrafts => "clear the draft comments",
        }
    }

    /// What a write that failed did not save.
    fn unsaved(self) -> &'static str {
        match self {
            Self::Review => "the change",
            Self::Analysis => "the analysis",
            Self::Threads => "the thread record",
            Self::Plans => "the plan",
            Self::PrDrafts => "the draft comments",
        }
    }
}

// Written by hand instead of with `thiserror` to keep the dependency tree small
// (docs/design.md, "Dependencies").
impl fmt::Display for Error {
    #[expect(
        clippy::too_many_lines,
        reason = "one arm per variant; split, a message would sit apart from its variant's peers"
    )]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SpawnGit(_) => write!(f, "cannot run git (is it installed and on PATH?)"),
            Self::Git { command, stderr } => write!(f, "git {command} failed: {}", stderr.trim()),
            Self::OutsideRepository { path } => {
                write!(f, "not a relative path inside the repository: {path}")
            }
            Self::Read { path, .. } => write!(f, "cannot read {} as text", path.display()),
            Self::FileTooLarge { path, bytes } => write!(
                f,
                "{} is {} MB, too large to show (the limit is {} MB)",
                path.display(),
                bytes.div_ceil(1_000_000),
                crate::repo::MAX_READ / 1_000_000
            ),
            Self::Highlight { path, .. } => write!(f, "cannot highlight {path}"),
            Self::Window(_) => write!(f, "cannot create the window"),
            Self::Webview(_) => write!(f, "cannot create the webview"),
            Self::SpawnWorker(_) => write!(f, "cannot start the thread that answers the page"),
            Self::OpenEditor(_) => write!(f, "cannot start the editor"),
            Self::Update(why) => write!(f, "{why}"),
            Self::NoScreen => write!(
                f,
                "no display to open the window on (start Postil from a logged-in desktop session)"
            ),
            Self::BenchInterrupted => write!(f, "window closed before the benchmark finished"),
            Self::BenchTimedOut { limit } => write!(
                f,
                "the benchmark did not finish within {limit} s (is the window on screen, and \
                 the screen not locked?)"
            ),
            Self::BadRequest(problem) => write!(f, "{problem}"),
            Self::NoSuchNote { id } => write!(f, "there is no note {id}"),
            Self::NoProject => write!(f, "no project is open (open a folder first)"),
            // The page knows this refusal by its first words (ui/open-folders.js).
            Self::ProjectChanged => write!(f, "another project opened since this was asked"),
            Self::Closing(what) => write!(f, "{what} is closing"),
            Self::NotAFolder { path } => write!(f, "{} is not a folder", path.display()),
            Self::NotARepository { path } => {
                write!(f, "{} is not in a git repository", path.display())
            }
            Self::TooBroad { path } => write!(
                f,
                "{} is not in a git repository (open a project folder inside it)",
                path.display()
            ),
            Self::WriteRecent { path, .. } => {
                write!(f, "cannot update the recent projects in {}", path.display())
            }
            Self::NoHome => write!(f, "cannot find the home directory (is HOME set?)"),
            Self::InvalidNote(problem) => write!(f, "cannot save the note: {problem}"),
            Self::NoteTextChanged { path } => write!(
                f,
                "cannot save the note: the selected lines are not at that place in your own \
                 {path} (if they are a run's changes, apply them first or ask its agent in a \
                 follow-up; if the file changed, copy the note, press Escape and select the lines \
                 again)"
            ),
            // The app never rewrites a record it cannot read, so what it holds is safe until the
            // engineer fixes or moves it.
            Self::ReadRecord { record, path, .. } => write!(
                f,
                "cannot read {} (fix its permissions or encoding, or move it aside to {})",
                path.display(),
                record.fallback()
            ),
            Self::ParseRecord { record, path, .. } => write!(
                f,
                "cannot parse {} (fix it, or move it aside to {})",
                path.display(),
                record.fallback()
            ),
            Self::InvalidRecord {
                record,
                path,
                problem,
            } => write!(
                f,
                "{}: {problem} (fix it, or move it aside to {})",
                path.display(),
                record.fallback()
            ),
            Self::WriteRecord { record, path, .. } => write!(
                f,
                "cannot write {} (check that its directory is writable; {} was not saved)",
                path.display(),
                record.unsaved()
            ),
            Self::RecordLocked {
                record,
                path,
                seconds,
            } => write!(
                f,
                "another writer held {} for {seconds} s, so {} was not saved (try again; \
                 `lsof` on that file names the process)",
                path.display(),
                record.unsaved()
            ),
            Self::TrashAnalysis { path, .. } => write!(
                f,
                "cannot move {} to the Trash (move it aside by hand to start over)",
                path.display()
            ),
            Self::AnalysisRefused(problem) => write!(f, "cannot analyze: {problem}"),
            Self::NoSuchDiagram { id } => write!(f, "the analysis has no diagram {id}"),
            Self::InvalidSettings(problem) => write!(f, "cannot save the settings: {problem}"),
            Self::SettingsLocked(problem) => write!(
                f,
                "cannot save the settings: {problem} (fix the file, or reset the settings)"
            ),
            Self::MemoryNotReady(problem) => {
                write!(f, "cannot turn team memory on: {problem}")
            }
            Self::MemorySetupRunning => write!(
                f,
                "the hippius-mem set up is still running (wait for it to finish)"
            ),
            Self::MemoryBusy => write!(
                f,
                "too many team memory writes are queued: wait for them to finish"
            ),
            Self::StartMemory(_) => write!(f, "cannot start a thread to run hippius-mem"),
            Self::SettingsChanged => write!(
                f,
                "cannot save the settings: the file changed since this window read it (the \
                 dialog now shows the file; make the change again)"
            ),
            Self::WriteSettings { path, .. } => write!(
                f,
                "cannot write {} (check that its directory is writable; the settings were not \
                 saved)",
                path.display()
            ),
            Self::WriteLayout { path, .. } => write!(
                f,
                "cannot save the pane widths to {} (they apply in this window only)",
                path.display()
            ),
            Self::WriteKept { path, source } => write!(
                f,
                "cannot keep it in {} ({source}); it stays in this window until it closes or opens another project",
                path.display()
            ),
            Self::AgentNotFound { program } => write!(
                f,
                "cannot find the agent's program {program} (install it, or change the agent's \
                 command in Settings)"
            ),
            Self::StartAgent { command, .. } => write!(f, "cannot start the agent ({command})"),
            Self::AgentSilent { step, seconds } => write!(
                f,
                "the agent did not answer {step} within {seconds} s (run it in a terminal: it \
                 may be waiting for you to sign in)"
            ),
            Self::AgentExited { stderr } if stderr.is_empty() => {
                write!(f, "the agent exited without a message")
            }
            Self::AgentExited { stderr } => write!(f, "the agent exited: {stderr}"),
            // ACP's code for "sign in first". Login is not handled in version 1 of the app
            // (docs/design.md, "Agents").
            Self::AgentRefused {
                step,
                code: AUTH_REQUIRED,
                message,
            } => write!(
                f,
                "the agent needs you to sign in (run it in a terminal and sign in there): \
                 {step} answered {message}"
            ),
            Self::AgentRefused {
                step,
                code,
                message,
            } => write!(f, "the agent refused {step}: {message} ({code})"),
            Self::AgentProtocol(problem) => write!(f, "the agent cannot be used: {problem}"),
            Self::Internal(problem) => f.write_str(problem),
            Self::AgentNotStarted { agent, why } => {
                write!(f, "{agent} is not started in this repository: {why}")
            }
            Self::EffortNotSet { level, why } => {
                write!(f, "Setting the effort to {level} failed ({why})")
            }
            Self::ModelNotOffered { model, offered } => {
                let mut listed = offered[..offered.len().min(MODELS_LISTED)].join(", ");
                if offered.is_empty() {
                    listed.push_str("none");
                } else if offered.len() > MODELS_LISTED {
                    listed.push_str(&format!(", and {} more", offered.len() - MODELS_LISTED));
                }

                write!(
                    f,
                    "the agent does not offer the model {model:?}; choose another for it in \
                     Settings (offered: {listed})"
                )
            }
            Self::ModelNotChoosable { model } => write!(
                f,
                "the agent does not let Postil choose its model; set it to Agent default in \
                 Settings (configured: {model:?})"
            ),
            Self::WriteRun { path, .. } => write!(
                f,
                "cannot write the run log {} (check that the directory is writable)",
                path.display()
            ),
            Self::ReadWorkingTree { stderr } => write!(
                f,
                "cannot read the working tree's changes to merge the thread into them, so \
                 nothing was applied: {}",
                stderr.trim()
            ),
            Self::CopyIndex { from, to, .. } => write!(
                f,
                "cannot copy the git index {} to {} for a snapshot of the working tree (check \
                 that both can be read and written)",
                from.display(),
                to.display()
            ),
            Self::WriteFolders { path, .. } => write!(
                f,
                "cannot save the open folders to {} (check that the git directory is writable)",
                path.display()
            ),
            Self::NoSuchPipeline { id } => write!(f, "there is no pipeline {id:?}"),
            Self::ReviewNotRecorded { number } => write!(
                f,
                "the review was posted to PR #{number}, but Postil could not record it in \
                 .git/postil/pipelines.json: it is on GitHub, so do not send it again"
            ),
            Self::AppliedNotRecorded { thread, .. } => write!(
                f,
                "the changes of thread {thread} are in your working tree, but Postil could not \
                 record it applied, so it stays open: do not apply it again; Discard frees its \
                 worktree"
            ),
            Self::MergeWaits(pull) => write!(
                f,
                "GitHub has not merged PR {pull} yet: it waits in its base branch's merge queue. \
                 Its work stays here until it is merged"
            ),
            Self::PipelineConflict(text) | Self::PipelineActive(text) => f.write_str(text),
            Self::PipelineOwnerBusy => f.write_str(
                "another Postil window was checking this repository's pipelines: try again",
            ),
            Self::NoSuchCommit { commit } => write!(
                f,
                "the repository has no commit {commit} (it may be gone since a history was \
                 rewritten)"
            ),
            Self::NewerPrDrafts { number } => write!(
                f,
                "the draft comments of PR #{number} were saved by a newer Postil: add them \
                 there, or update this one"
            ),
            Self::WritePrDrafts { path, .. } => write!(
                f,
                "cannot save the pull request's draft comments to {} (check that the git \
                 directory is writable)",
                path.display()
            ),
            Self::ReadUsage { path, .. } => {
                write!(f, "cannot read the usage ledger {}", path.display())
            }
            Self::ReadRun { path, .. } => write!(f, "cannot read the run log {}", path.display()),
            Self::TurnRunning => write!(
                f,
                "the agent is still working on the last prompt (wait for it, or cancel it)"
            ),
            Self::RunElsewhere => write!(
                f,
                "another Postil window is running an agent in this thread, or Postil is \
                 starting, ending or freeing it, or opening its pull request (wait for it, or \
                 stop it there)"
            ),
            Self::TooManyWorktrees { cap, kept } => write!(
                f,
                "this repository has {cap} worktrees, the most Postil keeps, and none could be \
                 freed{} (end a thread: Apply or Discard)",
                held_by(kept)
            ),
            Self::DiskFull { free, floor, kept } => write!(
                f,
                "{} GB is free on the worktrees' disk, under the {} GB Postil keeps free, after \
                 freeing the idle threads' worktrees{} (end a thread, or free space on the disk)",
                free / 1_000_000_000,
                floor / 1_000_000_000,
                held_by(kept)
            ),
            Self::TooManyRuns { live } => write!(
                f,
                "{} agents already work in this repository, in the threads of {} (wait for \
                 one to end, or stop one)",
                live.len(),
                live.join(", ")
            ),
            Self::PullRequestRefused(why) => write!(f, "no pull request was opened: {why}"),
            Self::BranchMovedOn { .. } => write!(
                f,
                "the pull request's branch changed or was deleted on GitHub since Postil last \
                 pushed to it; nothing was pushed"
            ),
            Self::NoGh => write!(
                f,
                "GitHub's gh command is not installed (brew install gh, then gh auth login)"
            ),
            Self::GitHub { command, message } => write!(f, "{command} failed: {message}"),
            Self::RunInOpenProject => write!(
                f,
                "a run is under way in the open project (wait for it, stop it, or ask again \
                 with \"stop\": true to stop it and open this one)"
            ),
            Self::NotWatched { path } => write!(
                f,
                "{} is neither the open project nor a repository the Hub follows (add it to \
                 the Hub first)",
                path.display()
            ),
            Self::NoSuchRequest => write!(
                f,
                "that request is no longer open (it was answered, withdrawn or cancelled)"
            ),
            Self::NoSuchRun { id, problem } => write!(f, "cannot show the run {id}: {problem}"),
            Self::NoCommit => write!(
                f,
                "the repository has no commit yet, and an agent works on a branch that starts \
                 from one (make a first commit, then try again)"
            ),
            Self::WriteWorktree { path, .. } => write!(
                f,
                "cannot make, move or remove {} (check that the folder above it is writable)",
                path.display()
            ),
            Self::ColonInPath { path } => write!(
                f,
                "cannot put an agent's worktree at {}: git cannot be kept from searching above \
                 a folder whose path holds a colon (rename the folder or volume that has it)",
                path.display()
            ),
            Self::ReadThreads { path, problem } => write!(
                f,
                "cannot read the threads in {}: {problem} (fix the file, or move it aside: \
                 Postil then forgets its threads, and their worktrees stay on disk)",
                path.display()
            ),
            Self::WriteThreads { path, .. } => write!(
                f,
                "cannot write {} (check that the git directory is writable)",
                path.display()
            ),
            Self::ThreadChanged {
                path,
                found,
                only_here: true,
            } => write!(
                f,
                "the worktree {} holds what is nowhere else: {found} (copy out what you want to \
                 keep; ask again to end or delete the thread with it)",
                path.display()
            ),
            Self::ThreadChanged { path, found, .. } => write!(
                f,
                "the worktree {} holds work Postil did not commit: {found} (commit it there to \
                 keep it with the thread, or remove it, then try again)",
                path.display()
            ),
            Self::NotAWorktree { path } => write!(
                f,
                "{} is not a worktree of this repository, so Postil leaves it alone (fix the \
                 thread's path in threads.json, or delete the folder yourself)",
                path.display()
            ),
            Self::WorktreeGitFiles { path, problem } => write!(
                f,
                "Postil runs no git in the worktree {}: {problem} (put it right there, then try \
                 again)",
                path.display()
            ),
            Self::ApplyConflict { stderr, behind } => write!(
                f,
                "the thread's changes do not fit your working tree, so none were applied: {} ({})",
                stderr.trim(),
                if *behind {
                    "they start from commits your branch does not have: pull, or switch to \
                     the branch they started from, then apply again"
                } else {
                    "commit or stash your changes to those files, then apply again"
                }
            ),
        }
    }
}

/// `"; kept: R1 (at work in another run); R4 (...)"` for the threads `kept`, each with why
/// its worktree could not be freed, or nothing when there are none.
fn held_by(kept: &[String]) -> String {
    if kept.is_empty() {
        String::new()
    } else {
        format!("; kept: {}", kept.join("; "))
    }
}

/// The error and its sources on one line, each after a colon, as the page and the `postil`
/// command show it.
pub fn error_chain(error: &Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        text.push_str(": ");
        text.push_str(&cause.to_string());
        source = cause.source();
    }

    text
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::SpawnGit(source)
            | Self::SpawnWorker(source)
            | Self::OpenEditor(source)
            | Self::StartMemory(source)
            | Self::Read { source, .. }
            | Self::ReadRecord { source, .. }
            | Self::WriteRecord { source, .. }
            | Self::TrashAnalysis { source, .. }
            | Self::WriteRecent { source, .. }
            | Self::WriteSettings { source, .. }
            | Self::StartAgent { source, .. }
            | Self::WriteRun { source, .. }
            | Self::CopyIndex { source, .. }
            | Self::WriteFolders { source, .. }
            | Self::WritePrDrafts { source, .. }
            | Self::WriteLayout { source, .. }
            | Self::WriteKept { source, .. }
            | Self::ReadUsage { source, .. }
            | Self::ReadRun { source, .. }
            | Self::WriteWorktree { source, .. }
            | Self::WriteThreads { source, .. } => Some(source),
            Self::ParseRecord { source, .. } => Some(source),
            Self::Highlight { source, .. } => Some(source),
            Self::Window(source) => Some(source),
            Self::AppliedNotRecorded { source, .. } => Some(source.as_ref()),
            Self::Webview(source) => Some(source),
            Self::Git { .. }
            | Self::OutsideRepository { .. }
            | Self::FileTooLarge { .. }
            | Self::NoScreen
            | Self::BenchInterrupted
            | Self::BenchTimedOut { .. }
            | Self::BadRequest(_)
            | Self::NoSuchNote { .. }
            | Self::NoProject
            | Self::ProjectChanged
            | Self::Closing(_)
            | Self::NotAFolder { .. }
            | Self::NotARepository { .. }
            | Self::TooBroad { .. }
            | Self::NoHome
            | Self::InvalidNote(_)
            | Self::NoteTextChanged { .. }
            | Self::InvalidRecord { .. }
            | Self::RecordLocked { .. }
            | Self::AnalysisRefused(_)
            | Self::NoSuchDiagram { .. }
            | Self::InvalidSettings(_)
            | Self::SettingsLocked(_)
            | Self::SettingsChanged
            | Self::MemoryNotReady(_)
            | Self::MemorySetupRunning
            | Self::MemoryBusy
            | Self::AgentNotFound { .. }
            | Self::AgentSilent { .. }
            | Self::AgentExited { .. }
            | Self::AgentRefused { .. }
            | Self::AgentProtocol(_)
            | Self::Internal(_)
            | Self::AgentNotStarted { .. }
            | Self::EffortNotSet { .. }
            | Self::ModelNotOffered { .. }
            | Self::ModelNotChoosable { .. }
            | Self::TurnRunning
            | Self::RunElsewhere
            | Self::TooManyRuns { .. }
            | Self::TooManyWorktrees { .. }
            | Self::DiskFull { .. }
            | Self::PullRequestRefused(_)
            | Self::BranchMovedOn { .. }
            | Self::NoGh
            | Self::GitHub { .. }
            | Self::RunInOpenProject
            | Self::NotWatched { .. }
            | Self::NoSuchRequest
            | Self::NoSuchRun { .. }
            | Self::NoCommit
            | Self::NoSuchCommit { .. }
            | Self::NoSuchPipeline { .. }
            | Self::MergeWaits(_)
            | Self::PipelineConflict(_)
            | Self::PipelineActive(_)
            | Self::PipelineOwnerBusy
            | Self::NewerPrDrafts { .. }
            | Self::ReviewNotRecorded { .. }
            | Self::ColonInPath { .. }
            | Self::ReadThreads { .. }
            | Self::ThreadChanged { .. }
            | Self::NotAWorktree { .. }
            | Self::WorktreeGitFiles { .. }
            | Self::ApplyConflict { .. }
            | Self::ReadWorkingTree { .. }
            | Self::Update(_) => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_not_offered_names_up_to_eight_offered_and_counts_the_rest() {
        let offered = |count: usize| Error::ModelNotOffered {
            model: "old".to_owned(),
            offered: (1..=count).map(|n| format!("m{n}")).collect(),
        };

        let start = "the agent does not offer the model \"old\"; choose another for it in \
                     Settings (offered: ";

        assert_eq!(offered(0).to_string(), format!("{start}none)"));
        assert_eq!(
            offered(8).to_string(),
            format!("{start}m1, m2, m3, m4, m5, m6, m7, m8)"),
            "exactly the limit: all named, none counted"
        );
        assert_eq!(
            offered(9).to_string(),
            format!("{start}m1, m2, m3, m4, m5, m6, m7, m8, and 1 more)")
        );
    }

    #[test]
    fn no_screen_says_where_to_start_postil_instead_and_is_not_an_io_error() {
        let error = Error::NoScreen;
        assert!(
            error.to_string().contains("logged-in desktop session"),
            "{error}"
        );
        assert!(std::error::Error::source(&error).is_none());
    }

    /// The refusal says once that the agent is not started, as the run shows it whole
    /// ([`error_chain`]): no "the agent cannot be used" before it (issue #381).
    #[test]
    fn an_agent_not_started_here_says_so_once_and_why() {
        let error = Error::AgentNotStarted {
            agent: "OpenCode",
            why: "the repository's .opencode/plugin holds OpenCode plugins".to_owned(),
        };

        assert_eq!(
            error_chain(&error),
            "OpenCode is not started in this repository: the repository's .opencode/plugin \
             holds OpenCode plugins"
        );
    }

    #[test]
    fn errors_an_engineer_can_act_on_name_the_thing_and_what_to_do() {
        let cases = [
            (
                Error::AgentSilent {
                    step: "initialize",
                    seconds: 30,
                },
                vec!["initialize", "30 s", "sign in"],
            ),
            (
                Error::RecordLocked {
                    record: Record::Analysis,
                    path: PathBuf::from("/r/.git/postil/analysis.lock"),
                    seconds: 2,
                },
                vec![
                    "/r/.git/postil/analysis.lock",
                    "2 s",
                    "the analysis was not saved",
                    "lsof",
                ],
            ),
            (
                Error::ColonInPath {
                    path: PathBuf::from("/Volumes/a:b/w"),
                },
                vec!["/Volumes/a:b/w", "colon", "rename"],
            ),
        ];
        for (error, words) in cases {
            let message = error.to_string();
            for word in words {
                assert!(message.contains(word), "{word:?} in {message:?}");
            }
        }
    }
}
