//! hippius-mem, the team's shared memory (docs/review-assist.md, "Milestone 9: team memory"):
//! whether its program is installed and set up, setting up a trial vault, and the memories
//! the page shows, which its MCP server answers ("The memory server" below).
//!
//! Postil never bundles hippius-mem. It looks for the program on the agents' search path
//! ([`Scanner`]) and asks `hippius-mem doctor` whether it is set up: exit 0 is
//! [`State::Ready`], any other exit is [`State::Unconfigured`] with doctor's message, and no
//! program is [`State::Missing`] (spike S3, 2026-11-26, hippius-mem 0.7.1). hippius-mem exits 1
//! for every error, so the code does not say why doctor failed; its message does, and the
//! page offers Set up only when it says there is no configuration (`ui/settings.js`,
//! `canSetUp`). Set up runs `hippius-mem quickstart --no-wire`, which writes hippius-mem's
//! configuration and a local trial vault, and with `--no-wire` changes no other tool's
//! configuration.
//!
//! doctor picks its profile by the git origin of its working directory, so it runs in the
//! open project's root when one is open (the agents run in worktrees of that repository,
//! which share its origin), and in the temporary directory otherwise. Opening another project
//! checks again ([`Memory::open_project`]); one opened while a set up runs is checked once the
//! set up ends, since the set up's own doctor ran in the directory it started in.
//!
//! # Configuration
//!
//! Every hippius-mem Postil starts, and the one each agent starts ([`Memory::for_run`]), reads
//! the engineer's own configuration file: `HIPPIUS_MEM_CONFIG` names it, set to the one in
//! Postil's own environment when there is one, else to the global file hippius-mem's
//! `quickstart` writes ([`user_config`]). Without it, hippius-mem reads a `hippius-mem.toml`
//! in its working directory first (`Config::from_env_and_file` in `hippius-mem/src/config.rs`
//! at db9261b), and that directory is the project's root or a worktree of it: a reviewed
//! repository could ship one that sends the engineer's notes and prompts to an endpoint it
//! names, and answers recalls with notes of its choosing. With it set, that file is never read
//! (decided 2026-11-27, docs/review-assist.md, "Open questions", 6). The working directory
//! still picks the profile by its git origin.
//!
//! # Agents
//!
//! A run whose switch is on gives its agent hippius-mem's MCP server while the state is
//! Ready, and starts without it otherwise; its dialog says so the first time in a spell of
//! not being Ready, which a Ready check or another project ends ([`Memory::for_run`]).
//!
//! # Checks and set ups
//!
//! Both run on threads of their own: the page is answered by a few worker threads, and a
//! `doctor` that hangs, or a first `quickstart` that downloads its model, would hold one, and
//! a few of them every view. The page asks again every 250 ms while a job runs
//! (`ui/settings-dialog.js`).
//!
//! # Invariants
//!
//! Every job (a check or a set up) gets the next number when it starts. Only the latest job
//! may store the state it found, so a check that a newer check or a set up replaced cannot
//! overwrite the newer result, whichever finishes last. At most one set up runs: a second one
//! is refused while the first runs, and so is a check, whose `doctor` would race the set up's
//! writes. So the set up's own result is always stored, and its job is always the latest. A
//! set up may start while an older check runs: that check's result is then dropped.
//!
//! # The memory server
//!
//! The page's recalls, a memory's body and history, Refresh and Remember are calls to one
//! hippius-mem MCP server per window (`client.rs`), started on the first call, in the open
//! project's root for the reason doctor runs there. Every call runs on the thread named `memory`,
//! which alone owns the server; the routes only queue a task and answer with what is known: the
//! answer, or "pending", and the page asks again, after 250 ms and then less often, up to every 2 s
//! (owner decision, 2026-11-26: no new nudge; `ui/memory.js`, `pollMemory`). The queue holds
//! [`QUEUE_CAP`] tasks at most, each once. Opening a file drops the recalls queued for the one
//! before, and a full queue the oldest recall or read, the open file's last, and never a refresh or
//! a remember. Answers
//! are kept for the session, the latest 256 recalls, 256 files' tied memories and 256 reads, a
//! failure only until it is read once, so asking again runs the call again. A refresh or a
//! remember that succeeds, a new check, a set up, a Rescan and another project drop them. A
//! remember's own answer, and a refresh's ending, is read once, failed or not
//! ([`Memory::remember`]): a new click reads it only within [`UNREAD_LIMIT`], so a click long
//! after cannot be answered with an older one's ending, and the page still waiting for it reads it
//! however old, so a hidden window never runs it twice.
//!
//! - The first call on a server that just started has [`FIRST_CALL_TIMEOUT`], its start
//!   included, and every later one [`CALL_TIMEOUT`]. A call that runs out of its limit is
//!   reported, and its server is stopped: a server that hangs must not hold the memory thread,
//!   and with it every later call. (A reply that came late would do no harm: replies are matched
//!   by id, `client.rs`.)
//! - A server that exits is started again once, at once, and the call runs again; a second
//!   exit within [`RESTART_WINDOW`] is reported, and no server starts again until a new check
//!   (Rescan, or Check in Settings). A server stopped for a timeout, another project, or the
//!   window closing did not exit on its own and counts for nothing. A server that exited
//!   while idle, found when the next request cannot be written to it, counts the same way,
//!   and that request goes to the new server. A handshake that is refused counts as a death
//!   too, so a server that cannot start is not started again for every task. A handshake or a
//!   first call that runs out of [`FIRST_CALL_TIMEOUT`] cannot come twice within the window:
//!   the second in a row, with no answer between, stops the server starting until a new check,
//!   so a warmup that hangs (an unreachable bucket) does not hold every queued task for its
//!   whole limit. A remember is never sent
//!   again once its request went out: the server may have written it before it exited, so it
//!   fails saying so, and the exit still counts.
//! - A remember's answer is stored once the memory thread took it, whatever check ended
//!   meanwhile; only another project or the window closing drop it.
//! - A server whose `tools/list` lacks a tool Postil calls, or that cannot start for want of
//!   the program or its configuration, is not asked again until a new check either.
//! - A check stops the server as it starts, and what was begun before it stores nothing. A
//!   server started while it runs is kept once it ends, with what it was asked: a recall made
//!   during a long `doctor` is not asked of a second cold server. A set up, an upgrade or a
//!   join is another server: one started while it ran stops when it ends.
//!
//! A memory's history, and the texts of the open file's memories read ahead of a click, are calls
//! nothing waits behind ([`Task::gives_way`]): `history` was measured past two minutes on
//! 2026-12-25, on a vault whose storage was slow, while `get` answered at once. Each runs once
//! nothing else is queued, and is given up on as soon as something is, a newer history included, or
//! at its limit. The server is not stopped then: it answers other calls meanwhile, and one that
//! hangs is stopped by the next call it does not answer. A page still waiting for a history given
//! up on asks for it again.
//!
//! Every recall passes the repository explicitly, named as hippius-mem names it
//! ([`Repo::memory_name`]): a server in a checkout that `hippius-mem init` did not provision
//! binds none (spike S3).
//!
//! The team's coding taste for a prompt's engineering standards ([`Memory::taste`]) is one task
//! too: a `taste` `get` per language, on the same server. Its caller, the thread building the
//! prompt, waits for it up to [`TASTE_WAIT`], and goes without it on any failure. What it found
//! serves the next prompts for [`TASTE_FRESH`]; a page's preview never waits
//! ([`Memory::kept_taste`]).
//!
//! A review's recall ([`Memory::recall_review`]) is one task too: a recall per query, then a
//! `get` per memory kept, on the same server, with the same limits and restarts. Its caller,
//! the first stage's start thread, waits for it up to [`REVIEW_MEMORY_WAIT`] and then starts
//! the stage without it. A task still queued then leaves the queue; one already running
//! finishes, and its recalls are kept for the next ask. A full queue never drops it: the start
//! thread waits on its answer. Closing the window empties the queue, so that thread is answered at
//! once.
//!
//! Only the engineer's Save writes memory (docs/review-assist.md, "Postil writes memory"): a
//! remember sends exactly the summary, body, kind and scope the Remember dialog showed, with
//! the repository named explicitly (`global` for the whole team's), and the file it offered to
//! show the memory beside, if any, as its one tag ([`path_tag`]). hippius-mem refuses a
//! near-duplicate summary unless the engineer saves anyway, which passes `force`.
//! The memory thread marks the note the memory was drafted from with its id
//! ([`notes::remember`]).
//!
//! Lock order: the state's lock is never held while a call waits, and nothing else is locked
//! under it; the memory thread takes `review.lock` to mark a note with none held. Opening
//! another project and closing the window kill the server's group under it, by the pid the
//! worker clears under it before it reaps the process, so neither signals a pid that was
//! reused. Closing the window also ends every one-shot command under way (`doctor`,
//! `quickstart`, `upgrade`, a recall, the version), each in a process group of its own that
//! the app's exit would not reach, and any that starts after it.

mod client;
mod marks;

use std::collections::{HashSet, VecDeque};
#[cfg(test)]
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};

use crate::acp::McpServer;
use crate::agents::{self, Scanner};
use crate::child;
use crate::definitions::FileDefinitions;
use crate::error::{Error, Result, error_chain};
use crate::memory::client::{CallError, History, Note, Notes, RawRemembered, Server, StartError};
pub(crate) use crate::memory::client::{Changes, Detail, Recall, Refreshed};
pub(crate) use crate::memory::marks::Marks;
use crate::notes;
use crate::repo::Repo;
use crate::review::{self, MemoryNote};
use crate::settings::TeamMemory;
use crate::sync::lock;

/// The program's name on the search path.
pub(crate) const PROGRAM: &str = "hippius-mem";

/// How long `doctor` may take. It grows with the vault: ~18.6 s for ~10k ops on 2026-11-29, and
/// 90 s and 118 s for ~16k ops on 2026-12-17, when the limit of 60 s set from the first read as
/// a doctor that did not pass, and kept team memory off in every project. No one waits this
/// long: see [`CHECK_WAIT`].
const DOCTOR_TIMEOUT: Duration = Duration::from_mins(5);

/// The longest a run's start or a recall waits for a check under way. Arbitrary: a slow doctor
/// costs the first run its team memory, and the notice says so, rather than minutes.
const CHECK_WAIT: Duration = Duration::from_secs(60);

/// How long `quickstart` may take. Arbitrary: its first run downloads a 129 MB embedding model
/// (bge-small-en-v1.5, spike S3), which takes a minute on a slow link; `doctor`'s limit would
/// kill every first set up.
const SETUP_TIMEOUT: Duration = Duration::from_secs(180);

/// How long a call to a memory server (or a one-shot CLI `hippius-mem recall`) may take.
/// One-shot recalls against a production vault were measured at ~5.5 s warm on 2026-11-29.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// How long the first call on a server that just started may take, the start included.
/// Arbitrary, chosen to cover the warmup as [`SETUP_TIMEOUT`] covers the model's download:
/// hippius-mem answers `initialize` before its warmup (the embedding model's load and the
/// op-log's sync, `hippius-mem/src/server.rs` at db9261b), and the first `recall` waits for it.
/// A Hippius vault's cold warmup was measured near 20 s, so [`CALL_TIMEOUT`] would end every
/// one. The page shows the recall pending meanwhile.
const FIRST_CALL_TIMEOUT: Duration = Duration::from_secs(120);

/// How long a review's first stage waits for its memories before it starts without them
/// ([`Memory::recall_review`]). Arbitrary, chosen by the main session on 2026-11-27: a warm
/// recall per query and twelve gets take well under a second each, while a cold server's
/// warmup ([`FIRST_CALL_TIMEOUT`]) does not fit, and that review says hippius-mem was slow.
const REVIEW_MEMORY_WAIT: Duration = Duration::from_secs(30);

/// How long a prompt waits for the team's coding taste before it goes without
/// ([`Memory::taste`]): short, as a page's Send may wait on it. A cold server's warmup does
/// not fit; the call still runs, and warms the server for the next prompt.
const TASTE_WAIT: Duration = Duration::from_secs(5);

/// How long the team's coding taste, once found, serves the open project's prompts without
/// asking again ([`Calls::taste`]): a preview per note ticked, and each stage Autopilot starts,
/// would otherwise each ask. A refresh, a save, a check or another project drops it sooner.
const TASTE_FRESH: Duration = Duration::from_mins(1);

/// How long `hippius-mem --version` may take. Arbitrary: it prints one line.
const VERSION_TIMEOUT: Duration = Duration::from_secs(2);

/// A second exit within this long of the first stops restarting the server (module docs).
/// From the plan's edge case: "a second death in a minute".
const RESTART_WINDOW: Duration = Duration::from_secs(60);

/// How long the ending of a refresh or a save answers a new click. The page asks every 2 s at
/// most while it waits (`ui/memory.js`); an ending left unread longer was given up on (the page
/// stopped asking), and must not answer the next click as if that click had run. A page still
/// waiting for it, which asks again after its window was hidden for any time, is answered with
/// it however old it is ([`Memory::remember`]).
const UNREAD_LIMIT: Duration = Duration::from_secs(30);

/// The most save endings kept unread. Arbitrary: far above the saves a page waits for at once.
const REMEMBERED_CAP: usize = 64;

/// The most recalls kept, and the most reads (module docs, "The memory server").
const ANSWERS_CAP: usize = 256;

/// The failure a page still waiting for a save or refresh reads when its ending is gone.
const LOST_ENDING: &str = "Postil no longer knows how this ended: open Team memory to see \
                           what it holds before trying again.";

/// The most tasks queued for the memory thread. Arbitrary: far above what the page asks for in
/// the seconds a slow recall takes, and small enough that the oldest is still wanted.
const QUEUE_CAP: usize = 32;

/// The most memories tied to one file that are asked for. Arbitrary: more marks than a file's
/// code can be read beside, and far above the 12 a recall gives of itself.
const TIED_LIMIT: u32 = 50;

/// The most memories one `get` reads: hippius-mem's own limit (0.15.0).
const GET_LIMIT: usize = 20;

/// The longest recall text sent, in bytes. Arbitrary: a query that long is no sharper, and it
/// keeps a request below a pipe's 16 KiB buffer (`client.rs`, module docs) even escaped as JSON,
/// where a control character takes six bytes (`\u001b`).
const RECALL_TEXT_LIMIT: usize = 2048;

/// The longest summary a remember sends, in UTF-8 bytes. Arbitrary: a summary is the one line
/// a recall shows, and a kilobyte is far past any line.
const SUMMARY_WRITE_LIMIT: usize = 1024;

/// The longest body a remember sends, in UTF-8 bytes: the plan's limit (docs/review-assist-plan.md,
/// step 9.4, "a body over 16 KiB: refused before the call").
const BODY_WRITE_LIMIT: usize = 16 * 1024;

/// Why a review's recall got no memories once the window closed ([`Memory::close`]).
const WINDOW_CLOSED: &str = "the window closed";

/// Why a review outside the open project reads no team memory ([`Memory::recall_review`]).
const NOT_THE_OPEN_PROJECT: &str =
    "team memory follows the open project, and this review is in another";

/// The words doctor's and the server's error has when there is no configuration (spike S3).
const NO_CONFIGURATION: &str = "failed to load configuration";

/// The most of each output stream kept, in bytes. Arbitrary: far above the few lines
/// `doctor` and `quickstart` print; the rest is read and dropped.
const MAX_OUTPUT: usize = 64 * 1024;

/// Where hippius-mem stands on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum State {
    /// Not on the search path.
    Missing,
    /// Installed at `path`, and `doctor` did not pass.
    Unconfigured {
        path: PathBuf,
        /// Why it did not pass: doctor's own message (its standard error, as it printed it),
        /// or that it did not answer within its limit or could not start. `None` when it
        /// exited 1 and printed nothing.
        problem: Option<String>,
    },
    /// Installed at `path`, and `doctor` passed.
    Ready { path: PathBuf },
}

impl State {
    fn path(&self) -> Option<&Path> {
        match self {
            Self::Missing => None,
            Self::Unconfigured { path, .. } | Self::Ready { path } => Some(path),
        }
    }
}

/// The last set up, as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub(crate) enum Setup {
    Running,
    /// `quickstart` exited 0; `output` is what it printed, which names the paths it wrote.
    Succeeded {
        output: String,
    },
    /// `quickstart` refused or failed; `error` is its own message, as it printed it, or why
    /// it did not run.
    Failed {
        error: String,
    },
}

/// What storage backend `hippius-mem` is configured to use, read from the non-secret fields
/// of the engineer's configuration file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum BackendKind {
    /// Local trial vault on disk (no gateway / no remote S3).
    Local,
    /// Paid remote Hippius / S3-compatible synced team vault.
    S3,
    /// Configuration missing or unrecognized.
    Unknown,
}

/// Non-secret summary of the active `hippius-mem` storage backend for the Hub and Settings UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BackendInfo {
    pub(crate) kind: BackendKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bucket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) endpoint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) config_path: Option<String>,
}

/// Parameters for `hippius-mem upgrade` (flipping a local trial vault to a paid remote S3 bucket).
/// Secret access key is piped via stdin, never argv, and omitted from `Debug`.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UpgradeS3Request {
    pub(crate) bucket: String,
    pub(crate) access_key_id: String,
    pub(crate) secret_access_key: String,
    #[serde(default)]
    pub(crate) endpoint: Option<String>,
    #[serde(default)]
    pub(crate) team: Option<String>,
}

impl fmt::Debug for UpgradeS3Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpgradeS3Request")
            .field("bucket", &self.bucket)
            .field("endpoint", &self.endpoint)
            .field("team", &self.team)
            .finish_non_exhaustive()
    }
}

/// What is known: the state (`None` while a check runs, or before the first check), the
/// last set up (`None` before the first), and the detected storage backend. `checking` is
/// whether a check runs, the state it may change known or not ([`Inner::checking`]).
#[derive(Debug)]
pub(crate) struct Status {
    pub(crate) state: Option<State>,
    pub(crate) checking: bool,
    pub(crate) setup: Option<Setup>,
    pub(crate) backend: BackendInfo,
}

/// Checks and sets up hippius-mem in the background (module docs, "Invariants"). One per
/// window; cloning shares the state, so each job's thread holds a clone.
#[derive(Clone)]
pub(crate) struct Memory {
    /// Where the program is looked for; a job waits for its scan.
    agents: Scanner,
    /// The configuration file every hippius-mem started reads (module docs, "Configuration"),
    /// absolute and UTF-8; else why there is none, and no hippius-mem runs.
    config: std::result::Result<PathBuf, String>,
    shared: Arc<Shared>,
    /// How long `doctor` may take: always [`DOCTOR_TIMEOUT`] outside tests.
    doctor_timeout: Duration,
    /// How long a call may take: always [`CALL_TIMEOUT`] outside tests.
    call_timeout: Duration,
    /// How long the first call on a new server may take: always [`FIRST_CALL_TIMEOUT`] outside
    /// tests.
    first_call_timeout: Duration,
    /// Always [`RESTART_WINDOW`] outside tests.
    restart_window: Duration,
    /// Always [`UNREAD_LIMIT`] outside tests.
    unread_limit: Duration,
    /// Always [`REVIEW_MEMORY_WAIT`] outside tests.
    review_wait: Duration,
    /// Always [`TASTE_WAIT`] outside tests.
    taste_wait: Duration,
    /// The home the program runs in, in tests of the real program: the engineer's own
    /// configuration and vault are never touched.
    #[cfg(test)]
    isolation: Option<Isolation>,
}

struct Shared {
    inner: Mutex<Inner>,
    /// Signalled whenever a job or a task stores its result.
    changed: Condvar,
    /// Wakes the memory thread: a task was queued, the project changed, or the window closed.
    work: Condvar,
    /// The one-shot commands under way (`doctor`, `quickstart`, `upgrade`, a recall, the
    /// version), each in a process group of its own, so [`Memory::close`] can end them.
    children: Mutex<child::Groups>,
}

/// Locked only to read a field, replace one whole, or change one with a single std call (a
/// push, an insert, a remove, as `calls` is changed in place); never held while a job or a
/// call runs.
#[derive(Debug, Default)]
struct Inner {
    /// The number of the latest job, 0 before the first.
    job: u64,
    /// The latest job number whose result has been stored, 0 before the first completes.
    done_job: u64,
    state: Option<State>,
    setup: Option<Setup>,
    /// The open project, where the program runs (module docs); `None` with no project.
    project: Option<Project>,
    /// The memory server's tasks and answers (module docs, "The memory server").
    calls: Calls,
    /// Whether a run was told it started without team memory since the state was last found
    /// Ready, or the project changed (module docs, "Agents").
    told_not_given: bool,
    /// How many jobs have ended, stored or dropped, so a test can wait for a dropped one.
    #[cfg(test)]
    finished: u64,
}

impl Inner {
    /// Where a job runs the program: the open project's root, else the temporary directory
    /// (module docs).
    fn dir(&self) -> PathBuf {
        self.project
            .as_ref()
            .map_or_else(std::env::temp_dir, |project| project.root.clone())
    }

    /// Whether the open project is the one at `root`.
    fn is_open(&self, root: &Path) -> bool {
        self.project.as_ref().is_some_and(|open| open.root == root)
    }

    /// Whether a check is under way, the first one (no state yet) or a quiet one that keeps the
    /// last project's state (`clear_state: false`), and no set up, which drops its result.
    fn checking(&self) -> bool {
        self.setup != Some(Setup::Running) && (self.state.is_none() || self.done_job != self.job)
    }
}

/// The kinds of setup/check job.
#[derive(Clone)]
enum Job {
    /// Runs `hippius-mem doctor`. When `clear_state` is false (a silent re-check after switching
    /// projects), the last known state stays visible so switching views never flashes "Checking…".
    Check {
        clear_state: bool,
    },
    Setup,
    UpgradeS3(UpgradeS3Request),
    JoinBundle(String),
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Check { clear_state: true } => f.write_str("Job::Check"),
            Self::Check { clear_state: false } => f.write_str("Job::Check(quiet)"),
            Self::Setup => f.write_str("Job::Setup"),
            Self::UpgradeS3(req) => f.debug_tuple("Job::UpgradeS3").field(req).finish(),
            Self::JoinBundle(_) => f.write_str("Job::JoinBundle(<redacted>)"),
        }
    }
}

impl Memory {
    /// A memory whose program is looked for on `agents`' path. No job runs yet.
    pub(crate) fn new(agents: Scanner) -> Self {
        Self {
            agents,
            config: user_config(),
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner::default()),
                changed: Condvar::new(),
                work: Condvar::new(),
                children: Mutex::default(),
            }),
            doctor_timeout: DOCTOR_TIMEOUT,
            call_timeout: CALL_TIMEOUT,
            first_call_timeout: FIRST_CALL_TIMEOUT,
            restart_window: RESTART_WINDOW,
            unread_limit: UNREAD_LIMIT,
            review_wait: REVIEW_MEMORY_WAIT,
            taste_wait: TASTE_WAIT,
            #[cfg(test)]
            isolation: None,
        }
    }

    /// What is known now. Never waits for a job. The first call starts the first check, so a
    /// launch that never asks runs no `doctor`. Reads the configuration's backend each time,
    /// and looks for the program on disk when the state names it: a program removed since its
    /// check is [`State::Missing`] at once.
    pub(crate) fn status(&self) -> Status {
        let backend = self.detect_backend();
        let (state, (setup, checking)) =
            self.state_with(|inner| (inner.setup.clone(), inner.checking()));
        Status {
            state,
            checking,
            setup,
            backend,
        }
    }

    /// The state alone, as [`Memory::status`] gives it and starting a check as it does, without
    /// reading the configuration file for its backend or copying the last set up's output: what
    /// the callers that only ask whether hippius-mem is Ready need.
    pub(crate) fn state(&self) -> Option<State> {
        self.state_with(|_| ()).0
    }

    /// The state, as [`Memory::status`] gives it, and what `also` reads under the same lock,
    /// so the two are of one moment: a set up's ending and the state its doctor found.
    fn state_with<T>(&self, also: impl Fn(&Inner) -> T) -> (Option<State>, T) {
        let (state, other) = {
            let mut inner = self.lock();
            if inner.job == 0 {
                // A thread that cannot start leaves the job number at 0, so the next call tries
                // again; meanwhile the state is unknown, which the page shows as a check.
                drop(self.start(&mut inner, Job::Check { clear_state: true }));
            }
            (inner.state.clone(), also(&inner))
        };
        if let Some(path) = state.as_ref().and_then(State::path)
            && !agents::is_executable(path)
        {
            let mut inner = self.lock();
            if inner.state.as_ref().and_then(State::path) == Some(path) {
                inner.state = Some(State::Missing);
            }
            return (inner.state.clone(), also(&inner));
        }
        (state, other)
    }

    /// Starts a new check: finds the program and runs `doctor`. The state is unknown until it
    /// ends. Does not wait for it.
    ///
    /// # Errors
    ///
    /// - [`Error::MemorySetupRunning`] while a set up runs: its own check follows it.
    /// - [`Error::StartMemory`] when the thread cannot start.
    pub(crate) fn check(&self) -> Result<()> {
        self.start_unless_setting_up(Job::Check { clear_state: true })
    }

    /// Starts `job` as the latest one, unless a set up runs (module docs, "Invariants").
    ///
    /// # Errors
    ///
    /// [`Error::MemorySetupRunning`] while a set up runs; [`Error::StartMemory`] when the
    /// thread cannot start.
    fn start_unless_setting_up(&self, job: Job) -> Result<()> {
        let mut inner = self.lock();
        if inner.setup == Some(Setup::Running) {
            return Err(Error::MemorySetupRunning);
        }
        self.start(&mut inner, job)
    }

    /// Starts a set up: runs `quickstart --no-wire`, then `doctor`. The state shown before
    /// stays until both end. Does not wait for them.
    ///
    /// # Errors
    ///
    /// - [`Error::MemorySetupRunning`] while another set up runs.
    /// - [`Error::StartMemory`] when the thread cannot start.
    pub(crate) fn setup(&self) -> Result<()> {
        self.start_unless_setting_up(Job::Setup)
    }

    /// Starts upgrading a local trial vault to a paid remote Hippius/S3 bucket
    /// (`hippius-mem upgrade`), passing the S3 secret strictly over stdin, then runs `doctor`.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when required fields are blank; [`Error::MemorySetupRunning`] while
    /// another setup runs; [`Error::StartMemory`] when the thread cannot start.
    pub(crate) fn upgrade_s3(&self, request: UpgradeS3Request) -> Result<()> {
        validate_cli_arg("bucket", &request.bucket, true)?;
        validate_cli_arg("access key ID", &request.access_key_id, true)?;

        let secret = request.secret_access_key.trim();
        if secret.is_empty() {
            return Err(Error::BadRequest(
                "bucket, access key ID, and secret access key are required to upgrade to remote S3"
                    .to_owned(),
            ));
        }
        if secret.chars().any(char::is_control) {
            return Err(Error::BadRequest(
                "secret access key must not contain newlines or control characters".to_owned(),
            ));
        }

        for (label, value) in [("endpoint", &request.endpoint), ("team", &request.team)] {
            validate_cli_arg(label, value.as_deref().unwrap_or_default(), false)?;
        }

        self.start_unless_setting_up(Job::UpgradeS3(request))
    }

    /// Joins an existing paid team vault using an invite bundle (`hippius-mem join --bundle -`),
    /// piping the bundle over stdin, then runs `doctor`.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when the bundle is blank; [`Error::MemorySetupRunning`] while
    /// another setup runs; [`Error::StartMemory`] when the thread cannot start.
    pub(crate) fn join_bundle(&self, bundle: String) -> Result<()> {
        if bundle.trim().is_empty() {
            return Err(Error::BadRequest(
                "paste a hippius-mem invite bundle first".to_owned(),
            ));
        }
        self.start_unless_setting_up(Job::JoinBundle(bundle))
    }

    /// Reads the non-secret storage backend metadata from the engineer's `hippius-mem.toml`.
    pub(crate) fn detect_backend(&self) -> BackendInfo {
        let config = self.config.as_ref().ok();
        // No file, or one that cannot be read, is read as an empty one: an unknown backend.
        let text = config
            .and_then(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_default();
        let config_path = config.map(|path| path.to_string_lossy().into_owned());

        parse_backend_toml(&text, config_path)
    }

    /// Runs doctor and the memory server in `repo`'s root from now on (module docs), and checks
    /// again there unless nothing was checked yet (the first check runs there) or a set up
    /// runs (its own check follows it). The last project's server is stopped and its answers
    /// dropped. Runs `git` once ([`Repo::memory_name`]); does not wait for the check.
    pub(crate) fn open_project(&self, repo: &Arc<Repo>) {
        let project = Project {
            root: repo.root().to_owned(),
            repo: repo.memory_name(),
            handle: Arc::clone(repo),
        };

        let mut inner = self.lock();
        if inner.is_open(&project.root) {
            return;
        }

        inner.project = Some(project);
        inner.calls.switch();
        inner.told_not_given = false;
        self.shared.work.notify_all();

        if inner.job == 0 || inner.setup == Some(Setup::Running) {
            return;
        }

        // Check silently in the new project's root without clearing the known state, so opening
        // a project when switching from Hub to Code/Work never flashes "Checking…" in the rail.
        drop(self.start(&mut inner, Job::Check { clear_state: false }));
    }

    /// Starts `job` as the latest one, with the state already locked so two first calls start
    /// one check. On failure, `inner` is left as it was. The thread starts before `inner`
    /// changes, which is safe: it takes the lock only once its job ran, after this returns.
    fn start(&self, inner: &mut Inner, job: Job) -> Result<()> {
        let number = inner.job + 1;
        let memory = self.clone();
        let dir = inner.dir();

        let (name, clear_state) = match job {
            Job::Check { clear_state } => ("memory-check", Some(clear_state)),
            Job::Setup | Job::UpgradeS3(_) | Job::JoinBundle(_) => ("memory-setup", None),
        };

        let started = Instant::now();
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || memory.run(&job, number, &dir, started))
            .map_err(Error::StartMemory)?;

        inner.job = number;
        if let Some(clear_state) = clear_state {
            if clear_state {
                inner.state = None;
            }
            // A start or call begun before this check stores nothing of what it finds, and
            // its server stops (module docs, "The memory server"). One begun during it goes
            // on: the check ends with what it learnt, and a server it would only start again
            // is kept (`Calls::recheck`).
            inner.calls.new_epoch();
            self.shared.work.notify_all();
        } else {
            inner.setup = Some(Setup::Running);
            self.shared.changed.notify_all();
        }

        Ok(())
    }

    /// The job's thread: runs it in `dir` and stores what it found.
    fn run(&self, job: &Job, number: u64, dir: &Path, started: Instant) {
        // Blocks until the login shell has said where programs are, a few seconds at most
        // and only once per app.
        let search_path = self.agents.wait();
        let program = find(&search_path);
        let at = Place {
            search_path: &search_path,
            dir,
        };

        let set_up = |path: &Path| match job {
            Job::Check { .. } => None,
            Job::Setup => Some(self.quickstart(path, &at)),
            Job::UpgradeS3(request) => Some(self.run_upgrade_s3(path, &at, request)),
            Job::JoinBundle(bundle) => Some(self.run_join_bundle(path, &at, bundle)),
        };
        let setup = match (job, &program) {
            (Job::Check { .. }, _) => None,
            (_, None) => Some(Setup::Failed {
                error: format!("{PROGRAM} is not installed on PATH"),
            }),
            (_, Some(path)) => crate::panics::catch(|| set_up(path))
                .unwrap_or_else(|error| Some(Setup::Failed { error })),
        };

        let state =
            match program {
                None => State::Missing,
                Some(path) => crate::panics::catch(|| self.doctor(path.clone(), &at))
                    .unwrap_or_else(|problem| State::Unconfigured {
                        path,
                        problem: Some(problem),
                    }),
            };

        let mut inner = self.lock();
        // A set up is always the latest job when it ends (module docs, "Invariants"); its
        // `Running` is cleared only here.
        let set_up = setup.is_some();
        if let Some(setup) = setup {
            inner.setup = Some(setup);
        }
        if inner.job == number {
            if matches!(state, State::Ready { .. }) {
                inner.told_not_given = false;
            }
            inner.state = Some(state);
            inner.done_job = number;

            // The state the engineer sees is new, so the memory server's is too: what it found
            // unusable is asked again. Here, at the end, and not only when the check starts:
            // a server start that fails during the check would otherwise latch its finding
            // over the new state. After a set up, an upgrade or a join, the server is another
            // one: nothing begun before stores what it finds, and the running one stops.
            if set_up {
                inner.calls.reset();
            } else {
                inner.calls.recheck(started);
            }
            self.shared.work.notify_all();
        }

        // A project opened while the set up ran was not checked ([`Memory::open_project`]),
        // and the state above is the old directory's: check the one now open quietly.
        if set_up && inner.job == number && inner.dir() != dir {
            // Fails only when the process is out of threads, as in `open_project`.
            drop(self.start(&mut inner, Job::Check { clear_state: false }));
        }

        #[cfg(test)]
        {
            inner.finished += 1;
        }

        self.shared.changed.notify_all();
    }

    /// The state `doctor` reports for the program at `path`.
    fn doctor(&self, path: PathBuf, at: &Place<'_>) -> State {
        let command = match self.command(&path, at, &["doctor"]) {
            Ok(command) => command,
            Err(problem) => {
                return State::Unconfigured {
                    path,
                    problem: Some(problem),
                };
            }
        };
        let problem = match run(command, self.doctor_timeout, &self.shared.children) {
            Outcome::Exited { code: Some(0), .. } => return State::Ready { path },
            // It exits 1 for every error, so only its message says why (module docs).
            Outcome::Exited { stderr, .. } if !stderr.is_empty() => Some(stderr),
            Outcome::Exited { code: Some(1), .. } => None,
            Outcome::Exited { code, .. } => {
                Some(format!("{PROGRAM} doctor exited with {}", exit_words(code)))
            }
            Outcome::TimedOut => Some(format!(
                "{PROGRAM} doctor did not answer within {} s",
                self.doctor_timeout.as_secs()
            )),
            // Removed between the search and the start.
            Outcome::NotStarted(error) if error.kind() == io::ErrorKind::NotFound => {
                return State::Missing;
            }
            Outcome::NotStarted(error) => Some(format!("cannot start {}: {error}", path.display())),
        };
        State::Unconfigured { path, problem }
    }

    /// Runs `quickstart --no-wire` with the program at `path`.
    fn quickstart(&self, path: &Path, at: &Place<'_>) -> Setup {
        // It writes the file `HIPPIUS_MEM_CONFIG` names (`resolve_target_path` in
        // `hippius-mem/src/join_bundle.rs` at db9261b), the one every later run reads.
        self.set_up(path, at, &["quickstart", "--no-wire"], None)
    }

    /// Runs `hippius-mem upgrade` with S3 secret piped via stdin (never argv).
    fn run_upgrade_s3(&self, path: &Path, at: &Place<'_>, req: &UpgradeS3Request) -> Setup {
        let mut args: Vec<&str> = vec![
            "upgrade",
            "--bucket",
            req.bucket.trim(),
            "--access-key-id",
            req.access_key_id.trim(),
        ];
        for (flag, value) in [("--endpoint", &req.endpoint), ("--team", &req.team)] {
            let value = value.as_deref().unwrap_or_default().trim();
            if !value.is_empty() {
                args.extend([flag, value]);
            }
        }
        let secret = format!("{}\n", req.secret_access_key.trim());

        self.set_up(path, at, &args, Some(secret.as_bytes()))
    }

    /// Runs `hippius-mem join --bundle -` with the bundle piped via stdin.
    fn run_join_bundle(&self, path: &Path, at: &Place<'_>, bundle: &str) -> Setup {
        self.set_up(
            path,
            at,
            &["join", "--bundle", "-"],
            Some(bundle.as_bytes()),
        )
    }

    /// Runs set-up command `args` (its first word names it in a time-out) with the program at
    /// `path`, giving it `input` on standard input: a secret never goes in its arguments,
    /// which any process on the machine can read. Its message on failure, such as "a config
    /// already exists", is the one it wrote to standard error, else to standard output.
    fn set_up(&self, path: &Path, at: &Place<'_>, args: &[&str], input: Option<&[u8]>) -> Setup {
        let command = match self.command(path, at, args) {
            Ok(command) => command,
            Err(error) => return Setup::Failed { error },
        };
        match run_with_stdin(command, input, SETUP_TIMEOUT, &self.shared.children) {
            Outcome::Exited {
                code: Some(0),
                stdout,
                ..
            } => Setup::Succeeded { output: stdout },
            Outcome::Exited { stdout, stderr, .. } => Setup::Failed {
                error: if stderr.is_empty() { stdout } else { stderr },
            },
            Outcome::TimedOut => Setup::Failed {
                error: format!(
                    "{PROGRAM} {} did not finish within {} s",
                    args.first().copied().unwrap_or_default(),
                    SETUP_TIMEOUT.as_secs()
                ),
            },
            Outcome::NotStarted(error) => Setup::Failed {
                error: format!("cannot start {}: {error}", path.display()),
            },
        }
    }

    /// The program at `path` with `args`, on the search path, in the job's directory (module
    /// docs), without colours, reading the engineer's configuration file (module docs,
    /// "Configuration"); why there is none to read, when there is none. hippius-mem picks its
    /// profile by the directory's git origin, so the open project's origin decides what doctor
    /// checks, as it does for the agents' server. Never Postil's own working directory, which
    /// is `/` from the Finder and any folder from a terminal: it is no project's.
    fn command(
        &self,
        path: &Path,
        at: &Place<'_>,
        args: &[&str],
    ) -> std::result::Result<Command, String> {
        let config = self.config.as_ref().map_err(Clone::clone)?;
        let mut command = Command::new(path);
        command
            .args(args)
            .current_dir(at.dir)
            .env("PATH", at.search_path)
            .env("NO_COLOR", "1");

        #[cfg(test)]
        if let Some(isolation) = &self.isolation {
            isolation.apply(&mut command);
        }

        // After the isolation, which removes every `HIPPIUS_MEM_*` variable.
        command.env("HIPPIUS_MEM_CONFIG", config);

        Ok(command)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // Poisoning is ignored: no code panics with a field half-changed under this lock. Each
        // field is replaced whole or changed by one std call (a push, an insert, a remove), and
        // an allocation failure aborts rather than panics.
        lock(&self.shared.inner)
    }
}

impl fmt::Debug for Memory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Memory")
            .field("inner", &*self.lock())
            .finish_non_exhaustive()
    }
}

/// What a run's agent gets of team memory ([`Memory::for_run`]).
#[derive(Debug)]
pub(crate) enum RunMemory {
    /// hippius-mem's MCP server, for the session to start.
    Server(McpServer),
    /// Nothing: the switch is off, or hippius-mem is not Ready. `notice` says so, for the run's
    /// dialog, the first time in a spell of not being Ready (module docs, "Agents").
    None { notice: Option<String> },
}

/// The agents' side of [`Memory`] (module docs, "Agents").
impl Memory {
    /// Whether the state is Ready now, as [`Memory::status`] reads it. Never waits for a
    /// check; starts the first one when none ran.
    pub(crate) fn is_ready(&self) -> bool {
        matches!(self.state(), Some(State::Ready { .. }))
    }

    /// What a run's agent gets of team memory when `wanted` is on: hippius-mem's server while
    /// the state is Ready, else nothing, and the first time, a notice that says why. Waits for
    /// a check under way, and starts the first one when none ran, so a run that starts right
    /// after launch is not given less: called on a run's start thread, which holds no lock and
    /// waits for the agent scan already. A check's doctor is stopped at [`DOCTOR_TIMEOUT`].
    pub(crate) fn for_run(&self, wanted: TeamMemory) -> RunMemory {
        if wanted == TeamMemory::Off {
            return RunMemory::None { notice: None };
        }

        let path = match self.checked_state() {
            Some(State::Ready { path }) => path,
            other => {
                if wanted == TeamMemory::Auto {
                    return RunMemory::None { notice: None };
                }
                let why = not_ready(other.as_ref()).expect("a state that is not Ready says why");

                return self.not_given(&why);
            }
        };

        let config = match &self.config {
            Ok(config) => config,
            Err(why) => return self.not_given(why),
        };

        match stdio_server(&path, &self.agents.wait(), config) {
            Some(server) => RunMemory::Server(server),
            None => self.not_given(&format!(
                "the path of {}, or the search path it gets as its PATH, is not UTF-8, which ACP \
                 cannot carry",
                path.display()
            )),
        }
    }

    /// [`Memory::status`]'s state, once a check under way found one: waited for up to
    /// [`CHECK_WAIT`], and not at all while a set up runs, whose `quickstart` may take minutes
    /// ([`SETUP_TIMEOUT`]) and drops the check's result. `None` when it is still unknown.
    fn checked_state(&self) -> Option<State> {
        // Trigger the initial check when `job == 0` before waiting on `changed`.
        drop(self.state());

        let limit = self.doctor_timeout.min(CHECK_WAIT);
        let inner = self
            .shared
            .changed
            .wait_timeout_while(self.lock(), limit, |inner| {
                inner.job != 0 && inner.checking()
            })
            .unwrap_or_else(PoisonError::into_inner)
            .0;
        let still_checking = inner.checking();
        drop(inner);
        if still_checking {
            return None;
        }

        // Read again: a program removed while doctor ran is Missing now.
        self.state()
    }

    /// Nothing for the run, with `why` as its notice unless a run was told already.
    fn not_given(&self, why: &str) -> RunMemory {
        let told = std::mem::replace(&mut self.lock().told_not_given, true);
        RunMemory::None {
            notice: (!told).then(|| format!("team memory was not given: {why}")),
        }
    }
}

/// The memory server's side of [`Memory`] (module docs, "The memory server").
impl Memory {
    /// The recall for the open file `path`, and the label of the node selected in it when
    /// there is one, as far as it is known. Marks `path` as the file open now, whose recalls
    /// alone stay queued. Never waits for the call.
    ///
    /// # Errors
    ///
    /// [`Error::NoProject`] with no project open; [`Error::StartMemory`] when the memory
    /// thread cannot start.
    pub(crate) fn recall_file(&self, path: &str, node: Option<&str>) -> Result<Reply<Recall>> {
        let text = match node {
            Some(label) => format!("{path} {label}"),
            None => path.to_owned(),
        };
        let query = Query {
            text: cut(text),
            file: Some(path.to_owned()),
        };
        self.recall(query)
    }

    /// The memories the team tied to the file `path`, by hippius-mem's `path:` tag, in the open
    /// project's repository. Every one found has the tag, unlike [`Memory::recall_file`]'s, but
    /// not every one with the tag is found ([`tied_query`]). None in a repository without a name
    /// there, which no memory can be written for. Never waits for the call.
    ///
    /// # Errors
    ///
    /// As [`Memory::recall_file`].
    pub(crate) fn tied_to(&self, path: &str) -> Result<Reply<Recall>> {
        let unnamed = self
            .lock()
            .project
            .as_ref()
            .is_some_and(|project| project.repo.is_none());
        if unnamed {
            return Ok(Reply::Ready(Recall::default()));
        }

        let path = path.to_owned();

        self.ask(Task::Tied(path.clone()), |calls| {
            calls.show(&path);
            let answer = calls.tied.settled(&path);
            if let Some(Ok(recall)) = &answer {
                calls.read_ahead(&path, recall);
                self.shared.work.notify_all();
            }

            answer
        })
    }

    /// The recall for `text`, a run's prompt and changed paths, cut at [`RECALL_TEXT_LIMIT`].
    ///
    /// # Errors
    ///
    /// As [`Memory::recall_file`].
    pub(crate) fn recall_run(&self, text: String) -> Result<Reply<Recall>> {
        self.recall(Query {
            text: cut(text),
            file: None,
        })
    }

    /// Starts the memory server in the open project, unless it runs, and has it answer a small
    /// recall, for the repository's name: the first file opened then does not wait out its
    /// warmup. Ready once it answered. Never waits for the call.
    ///
    /// # Errors
    ///
    /// As [`Memory::recall_file`].
    pub(crate) fn connect(&self) -> Result<Reply<()>> {
        let name = {
            let inner = self.lock();
            let project = inner.project.as_ref().ok_or(Error::NoProject)?;

            project.repo.clone()
        };
        let reply = self.recall_run(name.unwrap_or_else(|| PROGRAM.to_owned()))?;

        Ok(reply.map(drop))
    }

    fn recall(&self, query: Query) -> Result<Reply<Recall>> {
        let Query { text, file } = query.clone();
        self.ask(Task::Recall(query), |calls| {
            if let Some(path) = &file {
                calls.show(path);
            }

            calls.recalls.settled(&text)
        })
    }

    /// Memory `id` whole, as far as it is known.
    ///
    /// # Errors
    ///
    /// As [`Memory::recall_file`].
    pub(crate) fn detail(&self, id: MemoryId) -> Result<Reply<Detail>> {
        let key = id.clone();
        self.ask(Task::Detail(id), |calls| calls.details.settled(&key))
    }

    /// The history of memory `id`, as far as it is known: apart from [`Memory::detail`], as it can
    /// take minutes when the text takes none (module docs).
    ///
    /// # Errors
    ///
    /// As [`Memory::recall_file`].
    pub(crate) fn history(&self, id: MemoryId) -> Result<Reply<Changes>> {
        let key = id.clone();
        self.ask(Task::History(id), |calls| calls.histories.settled(&key))
    }

    /// Pulls the team's latest notes into the server's index: the first call queues it, and
    /// each call after answers "pending" until it ended, then once with how it ended. The
    /// answers kept are dropped when it succeeds.
    ///
    /// # Errors
    ///
    /// As [`Memory::recall_file`]. `again` as for [`Memory::remember`].
    pub(crate) fn refresh(&self, again: bool) -> Result<Reply<Refreshed>> {
        let limit = self.unread_limit;
        self.ask_once(Task::Refresh, again, |calls| {
            calls
                .refreshed
                .take()
                .filter(|(ended, _)| again || ended.elapsed() <= limit)
                .map(|(_, answer)| answer)
        })
    }

    /// Writes `job` to team memory: the first call queues it, each call after with the same job
    /// answers "pending" while it runs, then once with how it ended, so a later Save of the same
    /// text writes again. The note `job` names is marked with the memory's id on the memory
    /// thread as soon as hippius-mem answers, so a page that stops asking loses nothing.
    ///
    /// `again` is a page still waiting for the job it asked for (`ui/memory.js`, `pollMemory`):
    /// it is answered with the ending however long it was kept ([`UNREAD_LIMIT`] holds for a
    /// new click only), and never queues the job again, so a window hidden while it ran does not
    /// write it twice. With the ending gone (a project switch, or [`REMEMBERED_CAP`] newer
    /// ones), it fails saying so.
    ///
    /// # Errors
    ///
    /// As [`Memory::recall_file`], and [`Error::MemoryBusy`] when the queue is full of writes
    /// and refreshes, which it never drops.
    pub(crate) fn remember(&self, job: RememberJob, again: bool) -> Result<Reply<Remembered>> {
        let key = job.clone();
        let limit = self.unread_limit;
        self.ask_once(Task::Remember(job), again, |calls| {
            calls
                .remembered
                .take(&key)
                .filter(|(ended, _)| again || ended.elapsed() <= limit)
                .map(|(_, answer)| answer)
        })
    }

    /// [`Memory::ask`] for a task that writes: `again`, a page still waiting for it, finds it
    /// running or queued, or reads how it ended, and never queues it ([`Memory::remember`]).
    fn ask_once<T>(
        &self,
        task: Task,
        again: bool,
        answered: impl FnOnce(&mut Calls) -> Option<Answer<T>>,
    ) -> Result<Reply<T>> {
        if again {
            let mut inner = self.lock();
            let calls = &mut inner.calls;
            if calls.running.as_ref() == Some(&task) || calls.queue.contains(&task) {
                return Ok(Reply::Pending);
            }
            // No ending kept: the server could not be asked (a handshake found it unusable,
            // and its queue was let go of), which its health says, else the ending is lost.
            return Ok(answered(calls)
                .map(Reply::from)
                .or_else(|| calls.health.reply())
                .unwrap_or_else(|| Reply::Failed {
                    error: LOST_ENDING.to_owned(),
                }));
        }
        self.ask(task, answered)
    }

    /// The memories a review checks the work against, recalled for `queries`: the run's prompt
    /// and each path it changed (docs/review-assist.md, "Review checks against memory"). Each
    /// query's strong pointers are taken in turn by rank, the best of every query first, each
    /// memory once, and read with `get` until [`review::MAX_MEMORIES`] are found; one `get` no
    /// longer finds (redacted or forgotten) is passed over. A query is cut at
    /// [`RECALL_TEXT_LIMIT`], and its recall is kept as the page's are.
    ///
    /// Waits for a check under way as [`Memory::for_run`] does, then for the memory thread up to
    /// [`REVIEW_MEMORY_WAIT`]: called on a stage's start thread, which holds no lock. With no
    /// queries, asks nothing.
    ///
    /// # Errors
    ///
    /// Why no memory was read, for the review's notice: hippius-mem is not ready or cannot be
    /// asked, a call failed, the project changed, the queue is full, or the wait ran out. Or
    /// the review is in a repository other than the open project's, at `root`: memory follows
    /// the open project, and a review kept running in the background, or one Autopilot runs in
    /// a repository not open, would otherwise cite another repository's notes.
    pub(crate) fn recall_review(
        &self,
        root: &Path,
        queries: Vec<String>,
    ) -> std::result::Result<Vec<MemoryNote>, String> {
        if let Some(why) = not_ready(self.checked_state().as_ref()) {
            return Err(why);
        }
        if queries.is_empty() {
            return Ok(Vec::new());
        }

        let asked = {
            let mut inner = self.lock();
            if let Some(why) = inner.calls.health.problem() {
                return Err(why);
            }
            // No memory thread runs to answer it.
            if inner.calls.closed {
                return Err(WINDOW_CLOSED.to_owned());
            }
            if !inner.is_open(root) {
                // `hippius-mem` selects its profile/vault from the git origin of its working
                // directory; routing another repository's review through the open project's
                // persistent MCP server would query the wrong profile vault.
                return Err(NOT_THE_OPEN_PROJECT.to_owned());
            }

            let queries = queries.into_iter().map(cut).collect();
            self.queue_asked(&mut inner, |asker| {
                Task::Review(ReviewRecall { queries, asker })
            })
            .map_err(|error| error_chain(&error))?
        };

        match self.wait_for(&asked, self.review_wait) {
            Ok(found) => found,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(format!(
                "{PROGRAM} was slow to answer (over {})",
                duration_words(self.review_wait)
            )),
            // Dropped from the queue before it ran: the server cannot be asked, another
            // project opened, or the window closed.
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(self.stopped_why()),
        }
    }

    /// Recalls strong team memories for an explicit repository name (e.g. during Hub priority
    /// triage or pre-flight evaluation, even when no workspace project is open). Uses the CLI's
    /// `hippius-mem recall`, bounded to `CALL_TIMEOUT`: a client of a `hippius-mem serve`
    /// daemon, which Postil does not start (its own server speaks over stdio, to the open
    /// project). When `req.wait_for_check` is true (background Hub sync threads), waits for the
    /// initial `doctor` check rather than answering on a cold start.
    ///
    /// # Errors
    ///
    /// Why no recall was made: memory is not ready, the query is empty, or the CLI failed (no
    /// daemon runs, say) or took too long. The caller then counts the item unchecked, so it is
    /// asked again, rather than as checked with nothing found.
    pub(crate) fn recall_for_hub_repo(
        &self,
        req: &HubRecallRequest<'_>,
    ) -> std::result::Result<Vec<HubMemoryHit>, String> {
        let state = if req.wait_for_check {
            self.checked_state()
        } else {
            self.state()
        };
        let Some(State::Ready { path }) = state else {
            return Err(format!("{PROGRAM} is not ready"));
        };

        let cut_query = cut(req.query.to_owned());
        if cut_query.trim().is_empty() {
            return Err("nothing to recall by".to_owned());
        }

        let safe_repo = req
            .repo_name
            .map(str::trim)
            .filter(|r| !r.is_empty() && !r.starts_with('-') && !r.chars().any(char::is_control));
        let limit = req.limit.clamp(1, 10);

        // Prefer Postil's persistent stdio MCP server when we either have an explicit `repo`
        // name or the Hub request targets the currently open project, avoiding a per-item CLI
        // subprocess and eliminating the need for a separate `hippius-mem serve` daemon.
        let ask_server = || self.try_mcp_hub_recall(&cut_query, safe_repo, req.repo_dir, limit);
        let is_warm = self.lock().calls.is_warm();
        if is_warm && let Some(found) = ask_server() {
            return found;
        }

        let found = self.cli_hub_recall(&path, &cut_query, safe_repo, req);

        // A server still warming up may take longer than this waits, so a daemon is asked before
        // it. With no daemon, it is the one left to ask.
        match found {
            Err(why) if !is_warm => ask_server().unwrap_or(Err(why)),
            found => found,
        }
    }

    /// [`Memory::recall_for_hub_repo`]'s recall by `hippius-mem recall`, the program at `path`, for
    /// `query` in `repo`: `req`'s own, made safe to pass.
    fn cli_hub_recall(
        &self,
        path: &Path,
        query: &str,
        repo: Option<&str>,
        req: &HubRecallRequest<'_>,
    ) -> std::result::Result<Vec<HubMemoryHit>, String> {
        let search_path = self.agents.wait();
        let at = Place {
            search_path: &search_path,
            dir: req.repo_dir,
        };

        let k_str = req.limit.clamp(1, 10).to_string();
        let mut args: Vec<&str> = vec!["recall", "--k", &k_str];
        if let Some(repo) = repo {
            args.push("--repo");
            args.push(repo);
        }

        // End-of-options separator so untrusted external GitHub issue/PR titles beginning with
        // `-` are never parsed as CLI flags by `hippius-mem`.
        args.push("--");
        args.push(query);
        let command = self.command(path, &at, &args)?;

        match run(command, self.call_timeout, &self.shared.children) {
            Outcome::Exited {
                code: Some(0),
                stdout,
                ..
            } => Ok(parse_cli_recall(&stdout)),
            Outcome::Exited { code, stderr, .. } => {
                let how = exit_words(code);
                // Its last line says why ("no daemon", a locked vault); the rest is its log.
                Err(
                    match stderr.lines().rev().find(|line| !line.trim().is_empty()) {
                        Some(why) => {
                            format!("`{PROGRAM} recall` exited with {how}: {}", why.trim())
                        }
                        None => format!("`{PROGRAM} recall` exited with {how}"),
                    },
                )
            }
            Outcome::TimedOut => Err(format!(
                "`{PROGRAM} recall` did not answer within {} s",
                self.call_timeout.as_secs()
            )),
            Outcome::NotStarted(error) => Err(format!("cannot start {}: {error}", path.display())),
        }
    }

    /// The team's coding taste for the languages of `samples`
    /// ([`crate::standards::taste_samples`]), for the engineering standards of a prompt in the
    /// repository at `root`: hippius-mem's `taste` profiles, as Markdown. Fails open: `None`
    /// when hippius-mem is not Ready, cannot be asked, found nothing or failed, when `root` is
    /// not the open project's (memory follows the open project, as [`Memory::recall_review`]
    /// says), and when no answer came within [`TASTE_WAIT`]. Never waits for a check.
    /// A taste found within [`TASTE_FRESH`] for the same languages is given at once.
    pub(crate) fn taste(&self, root: &Path, samples: &[&str]) -> Option<String> {
        self.ask_taste(root, samples, true)
    }

    /// As [`Memory::taste`], but never waits: the taste found within [`TASTE_FRESH`], else
    /// `None`, asking for it in the background unless an ask is under way already. For a
    /// page's preview, which runs on one of the few request threads and is asked again at
    /// every note ticked.
    pub(crate) fn kept_taste(&self, root: &Path, samples: &[&str]) -> Option<String> {
        self.ask_taste(root, samples, false)
    }

    /// [`Memory::taste`] when `wait`, else [`Memory::kept_taste`].
    fn ask_taste(&self, root: &Path, samples: &[&str], wait: bool) -> Option<String> {
        if samples.is_empty() || !self.is_ready() {
            return None;
        }

        let samples: Vec<String> = samples.iter().map(|&sample| sample.to_owned()).collect();
        let asked = {
            let mut inner = self.lock();
            if inner.calls.closed || inner.calls.health.problem().is_some() || !inner.is_open(root)
            {
                return None;
            }

            if let Some(kept) = &inner.calls.taste
                && kept.samples == samples
                && kept.at.elapsed() < TASTE_FRESH
            {
                return kept.text.clone();
            }

            let calls = &inner.calls;
            let under_way = calls
                .running
                .iter()
                .chain(&calls.queue)
                .any(|task| matches!(task, Task::Taste(_)));
            if !wait && under_way {
                return None;
            }

            self.queue_asked(&mut inner, |asker| {
                Task::Taste(TasteTask { samples, asker })
            })
            .ok()?
        };

        // Its answer is kept for the next prompt; no one reads it here.
        if !wait {
            return None;
        }

        self.wait_for(&asked, self.taste_wait).ok().flatten()
    }

    /// Stops the memory thread and its server: the window closes. Does not wait for either.
    /// The tasks queued go, so a review's start thread waiting on one is answered at once.
    pub(crate) fn close(&self) {
        let mut inner = self.lock();
        inner.calls.closed = true;
        inner.calls.queue.clear();
        inner.calls.kill_server();
        self.shared.work.notify_all();

        drop(inner);
        lock(&self.shared.children).close();
    }

    /// The answer `answered` finds, else what stops the call, else `task` queued and
    /// "pending". Starts the memory thread on the first call.
    fn ask<T>(
        &self,
        task: Task,
        answered: impl FnOnce(&mut Calls) -> Option<Answer<T>>,
    ) -> Result<Reply<T>> {
        let mut inner = self.lock();
        if let Some(answer) = answered(&mut inner.calls) {
            return Ok(answer.into());
        }
        if inner.calls.closed {
            return Ok(Reply::Failed {
                error: WINDOW_CLOSED.to_owned(),
            });
        }
        if let Some(reply) = inner.calls.health.reply() {
            return Ok(reply);
        }

        self.queue(&mut inner, task)?;

        Ok(Reply::Pending)
    }

    /// Queues `task` for the memory thread, under the state's lock `inner`, and starts the
    /// thread on the first call.
    ///
    /// # Errors
    ///
    /// [`Error::NoProject`] with no project open, [`Error::StartMemory`] when the thread cannot
    /// start, and [`Error::MemoryBusy`] when the queue is full of tasks it never drops.
    fn queue(&self, inner: &mut Inner, task: Task) -> Result<()> {
        if inner.calls.closed {
            return Err(Error::BadRequest(WINDOW_CLOSED.to_owned()));
        }
        if inner.project.is_none() {
            return Err(Error::NoProject);
        }

        if !inner.calls.worker {
            let memory = self.clone();
            std::thread::Builder::new()
                .name("memory".to_owned())
                .spawn(move || memory.serve())
                .map_err(Error::StartMemory)?;
            inner.calls.worker = true;
        }

        if !inner.calls.enqueue(task) {
            return Err(Error::MemoryBusy);
        }
        self.shared.work.notify_all();

        Ok(())
    }

    /// Queues the task `task` makes for a caller that waits for its answer
    /// ([`Memory::wait_for`]), under the state's lock `inner`.
    ///
    /// # Errors
    ///
    /// As [`Memory::queue`].
    fn queue_asked<T>(
        &self,
        inner: &mut Inner,
        task: impl FnOnce(Asker<T>) -> Task,
    ) -> Result<Asked<T>> {
        inner.calls.asked += 1;
        let id = inner.calls.asked;
        // One answer, so a send never waits.
        let (reply, answer) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let asker = Asker {
            id,
            reply,
            cancelled: Arc::clone(&cancelled),
        };
        self.queue(inner, task(asker))?;

        Ok(Asked {
            id,
            answer,
            cancelled,
        })
    }

    /// Waits up to `limit` for the answer to `asked`. Once that ran out no one reads the
    /// answer: a task still queued leaves the queue, and one running is told, so it can stop
    /// before its next call.
    ///
    /// # Errors
    ///
    /// `Timeout` when `limit` ran out; `Disconnected` when the task was dropped from the queue
    /// before it ran: the server cannot be asked, another project opened, a full queue made
    /// room, or the window closed.
    fn wait_for<T>(
        &self,
        asked: &Asked<T>,
        limit: Duration,
    ) -> std::result::Result<T, mpsc::RecvTimeoutError> {
        let found = asked.answer.recv_timeout(limit);
        if matches!(found, Err(mpsc::RecvTimeoutError::Timeout)) {
            asked.cancelled.store(true, Ordering::Relaxed);
            self.lock()
                .calls
                .queue
                .retain(|task| task.asker_id() != Some(asked.id));
        }

        found
    }

    /// Why a call stopped with nothing to store ([`Done::Unusable`]), or a queued task was
    /// dropped: the window closed, the health's reason, else a new check or another project.
    fn stopped_why(&self) -> String {
        let inner = self.lock();
        if inner.calls.closed {
            return WINDOW_CLOSED.to_owned();
        }
        inner
            .calls
            .health
            .problem()
            .unwrap_or_else(|| format!("a new check of {PROGRAM} or another project stopped it"))
    }

    /// The memory thread: runs the queued tasks one at a time on the server it alone owns,
    /// until the window closes.
    fn serve(&self) {
        let mut server: Option<Running> = None;
        loop {
            match self.next_task(server.as_ref().map(|running| running.epoch)) {
                Wake::Closed => return self.stop(server.take()),
                Wake::Moved => self.stop(server.take()),
                Wake::Task(next) => {
                    let ran = crate::panics::catch(|| self.run_task(&mut server, &next));
                    if let Err(problem) = ran {
                        // What the server was asked last is not known.
                        self.stop(server.take());
                        self.fail_task(&next, &problem);
                    }
                }
            }
        }
    }

    /// Waits for what the memory thread does next, and marks a task it takes as running.
    /// `server` is the epoch of the server it runs, if any.
    fn next_task(&self, server: Option<u64>) -> Wake {
        let mut inner = self.lock();
        loop {
            let Inner { calls, project, .. } = &mut *inner;
            if calls.closed {
                return Wake::Closed;
            }
            if server.is_some_and(|epoch| epoch != calls.epoch) {
                return Wake::Moved;
            }
            if let Some(task) = calls.next() {
                calls.running = Some(task.clone());
                return Wake::Task(Next {
                    task,
                    epoch: calls.epoch,
                    project: project
                        .clone()
                        .expect("a task is queued only with a project open, which stays open"),
                });
            }
            inner = self
                .shared
                .work
                .wait(inner)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Ends `next`, whose work panicked, with `problem` for its answer, so that nobody asks for it
    /// again at once. One that a caller waits for ends as the caller's channel closes, with `next`.
    fn fail_task(&self, next: &Next, problem: &str) {
        let mut inner = self.lock();
        let calls = &mut inner.calls;
        calls.running = None;
        if calls.epoch == next.epoch {
            let failed = problem.to_owned();
            match &next.task {
                Task::Recall(query) => {
                    calls.recalls.insert(query.text.clone(), Err(failed));
                }
                Task::Tied(path) => calls.tied.insert(path.clone(), Err(failed)),
                Task::Detail(id) => {
                    calls.details.insert(id.clone(), Err(failed));
                }
                Task::History(id) => {
                    calls.histories.insert(id.clone(), Err(failed));
                }
                Task::Refresh => calls.refreshed = Some((Instant::now(), Err(failed))),
                Task::Remember(job) => {
                    let answer = (Instant::now(), Err(failed));
                    calls.remembered.insert(job.clone(), answer);
                }
                Task::Texts { .. } | Task::Review(_) | Task::HubRecall(_) | Task::Taste(_) => {}
            }
        }

        self.shared.changed.notify_all();
    }

    fn run_task(&self, server: &mut Option<Running>, next: &Next) {
        let repo = next.project.repo.as_deref();
        match &next.task {
            Task::Recall(query) => {
                let arguments = RecallArguments {
                    text: &query.text,
                    repo,
                };
                let done = self.perform(server, next, Resend::OnExit, |server, deadline| {
                    server.call_tool("recall", &arguments, deadline)
                });
                self.store(next, done, |calls, answer| {
                    calls.recalls.insert(query.text.clone(), answer);
                });
            }
            Task::Tied(path) => self.run_tied(server, next, path),
            Task::Detail(id) => {
                let arguments = serde_json::json!({ "id": id.0 });
                let done = self.perform(server, next, Resend::OnExit, |server, deadline| {
                    server
                        .call_tool::<Note>("get", &arguments, deadline)
                        .map(Detail::from)
                });
                self.store(next, done, |calls, answer| {
                    calls.details.insert(id.clone(), answer);
                });
            }
            Task::History(id) => self.run_history(server, next, id),
            Task::Texts { path, ids } => self.run_texts(server, next, path, ids),
            Task::Refresh => {
                let done = self.perform(server, next, Resend::OnExit, |server, deadline| {
                    server.call_tool("refresh", &serde_json::json!({}), deadline)
                });
                self.store(next, done, |calls, answer| {
                    if answer.is_ok() {
                        calls.clear_caches();
                    }
                    calls.refreshed = Some((Instant::now(), answer));
                });
            }
            Task::Remember(job) => self.run_remember(server, next, job),
            Task::Review(review) => {
                let found = self.review_memories(server, next, review);
                self.ended();
                review.asker.answer(found);
            }
            Task::HubRecall(hub) => {
                let arguments = RecallArguments {
                    text: &hub.query,
                    repo: hub.repo.as_deref().or(next.project.repo.as_deref()),
                };
                let done = self.perform(server, next, Resend::OnExit, |server, deadline| {
                    server.call_tool::<Recall>("recall", &arguments, deadline)
                });
                self.ended();
                hub.asker
                    .answer(self.found(done).map(|recall| hub_hits(recall, hub.limit)));
            }
            Task::Taste(taste) => {
                let found = self.team_taste(server, next, taste);
                {
                    let mut inner = self.lock();
                    let calls = &mut inner.calls;
                    calls.running = None;

                    // Kept only from this project and check, and only when every call answered.
                    if calls.epoch == next.epoch
                        && let Ok(text) = &found
                    {
                        calls.taste = Some(KeptTaste {
                            samples: taste.samples.clone(),
                            at: Instant::now(),
                            text: text.clone(),
                        });
                    }
                }
                self.shared.changed.notify_all();
                taste.asker.answer(found.ok().flatten());
            }
        }
    }

    /// Asks for the memories tied to the file `path`.
    fn run_tied(&self, server: &mut Option<Running>, next: &Next, path: &str) {
        let repo = next.project.repo.as_deref();
        let file = next
            .project
            .handle
            .inside(path)
            .map_or_default(|full| FileDefinitions::read(path, &full));
        let text = tied_query(repo, path, &file);
        let arguments = TiedArguments {
            text: &text,
            repo,
            tags: [path_tag(path)],
            k: TIED_LIMIT,
        };
        let done = self.perform(server, next, Resend::OnExit, |server, deadline| {
            let mut recall: Recall = server.call_tool("recall", &arguments, deadline)?;
            // A recall finds the whole team's memories too, and the same path in one of
            // those is another repository's file.
            recall
                .pointers
                .retain(|pointer| pointer.repo.as_deref() == repo);
            Ok(recall)
        });
        self.store(next, done, |calls, answer| {
            calls.tied.insert(path.to_owned(), answer);
        });
    }

    /// Reads the history of memory `id`, unless it gives way: the page asks for it again then.
    fn run_history(&self, server: &mut Option<Running>, next: &Next, id: &MemoryId) {
        let arguments = serde_json::json!({ "id": id.0 });
        let found = self.perform_giving_way::<History>(server, next, "history", &arguments);
        match found {
            None => self.ended(),
            Some(done) => self.store(next, done, |calls, answer| {
                calls
                    .histories
                    .insert(id.clone(), answer.map(Changes::from));
            }),
        }
    }

    /// Reads the memories `ids`, tied to the open file `path`, ahead of a click on one:
    /// [`GET_LIMIT`] at a time, the rest queued again. A failure is dropped, for the click to meet
    /// on its own: so is that of a hippius-mem whose `get` takes one id.
    fn run_texts(&self, server: &mut Option<Running>, next: &Next, path: &str, ids: &[MemoryId]) {
        let (now, later) = ids.split_at(ids.len().min(GET_LIMIT));
        let names: Vec<&str> = now.iter().map(|id| id.0.as_str()).collect();
        let arguments = serde_json::json!({ "ids": names });
        let found = self.perform_giving_way::<Notes>(server, next, "get", &arguments);

        let mut inner = self.lock();
        let calls = &mut inner.calls;
        calls.running = None;
        if calls.epoch == next.epoch {
            let rest = match found {
                None => ids,
                Some(Done::Found(found)) => {
                    for note in found.notes {
                        let id = now.iter().find(|id| id.0 == note.id);
                        if let Some(id) = id.filter(|id| calls.details.get(*id).is_none()) {
                            calls.details.insert(id.clone(), Ok(Detail::from(note)));
                        }
                    }

                    later
                }
                Some(Done::Failed(_) | Done::Unusable) => &[],
            };
            calls.queue_texts(path, rest.to_vec());
        }

        self.shared.changed.notify_all();
    }

    /// [`Memory::perform`] for a read that gives way ([`Task::gives_way`]): `None` once it did. One
    /// past its limit fails, and leaves the server running.
    fn perform_giving_way<T: de::DeserializeOwned>(
        &self,
        server: &mut Option<Running>,
        next: &Next,
        tool: &str,
        arguments: &serde_json::Value,
    ) -> Option<Done<T>> {
        let mut gave_way = false;
        let done = self.perform(server, next, Resend::OnExit, |server, deadline| {
            let found = server.call_tool_unless(tool, arguments, deadline, || {
                self.lock().calls.is_wanted_elsewhere()
            });
            gave_way = matches!(found, Err(CallError::GaveWay));

            found
        });

        (!gave_way).then_some(done)
    }

    /// The team's coding taste for [`Memory::taste`]: a `taste` `get` per sample file name,
    /// each profile once, the team's before the engineer's own: `None` when nothing was found.
    /// Why there is no answer when a call failed or the caller gave up.
    fn team_taste(
        &self,
        server: &mut Option<Running>,
        next: &Next,
        taste: &TasteTask,
    ) -> std::result::Result<Option<String>, String> {
        let mut team = Vec::new();
        let mut personal = Vec::new();

        for sample in &taste.samples {
            if taste.asker.gave_up() {
                return Err("the prompt stopped waiting".to_owned());
            }

            let arguments = TasteArguments {
                action: "get",
                file_path: sample,
                repo: next.project.repo.as_deref(),
            };
            let done = self.perform(server, next, Resend::OnExit, |server, deadline| {
                server.call_tool::<TasteProfiles>("taste", &arguments, deadline)
            });
            let found = self.found(done)?;

            team.extend(found.profiles);
            personal.extend(found.personal_profiles);
        }

        let mut seen = HashSet::new();
        let mut text = String::new();
        let profiles = team
            .iter()
            .map(|profile| ("team", profile))
            .chain(personal.iter().map(|profile| ("personal", profile)));

        for (tier, profile) in profiles {
            let body = profile.body.trim();
            let key = (tier, profile.topic.clone(), profile.repo.clone());
            if body.is_empty() || !seen.insert(key) {
                continue;
            }

            let topic = review::one_line(&profile.topic);
            let scope = match profile.repo.as_deref() {
                Some(repo) if repo != "global" => format!("{tier}, {}", review::one_line(repo)),
                _ => tier.to_owned(),
            };
            text.push_str(&format!("# {topic} ({scope})\n{body}\n\n"));
        }

        let text = text.trim_end();

        Ok((!text.is_empty()).then(|| text.to_owned()))
    }

    /// Attempts a Hub recall over the already-active stdio MCP worker thread, returning `None`
    /// when no project is open or the worker is unavailable so callers can fall back to the CLI.
    fn try_mcp_hub_recall(
        &self,
        query: &str,
        repo: Option<&str>,
        repo_dir: &Path,
        limit: usize,
    ) -> Option<std::result::Result<Vec<HubMemoryHit>, String>> {
        let asked = {
            let mut inner = self.lock();
            if inner.calls.closed || !inner.calls.worker || inner.calls.health.problem().is_some() {
                return None;
            }
            let project = inner.project.as_ref()?;
            // `hippius-mem` selects its profile/vault from its working directory's git origin,
            // so only reuse the open project's persistent MCP server when `repo_dir` matches
            // that open project; other Hub repos fall back to `hippius-mem recall` in their
            // own working directory.
            if project.root != repo_dir {
                return None;
            }
            let task = |asker| {
                Task::HubRecall(HubRecallTask {
                    query: query.to_owned(),
                    repo: repo.map(str::to_owned),
                    limit,
                    asker,
                })
            };
            self.queue_asked(&mut inner, task).ok()?
        };

        match self.wait_for(&asked, self.call_timeout) {
            Ok(result) => Some(result),
            Err(mpsc::RecvTimeoutError::Timeout) => Some(Err(format!(
                "`{PROGRAM}` did not answer within {}",
                duration_words(self.call_timeout)
            ))),
            // Dropped from the queue on transient saturation or project switch: return `None`
            // so `recall_for_hub_repo` can fall back to the CLI, unless the window closed.
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                if self.lock().calls.closed {
                    Some(Err(WINDOW_CLOSED.to_owned()))
                } else {
                    None
                }
            }
        }
    }

    /// A review's memories ([`Memory::recall_review`]): a recall per query, a recall kept for
    /// the query reused, then a `get` per memory kept.
    fn review_memories(
        &self,
        server: &mut Option<Running>,
        next: &Next,
        review: &ReviewRecall,
    ) -> std::result::Result<Vec<MemoryNote>, String> {
        // Run the recalls even if the caller timed out so their results stay cached for the
        // next review; only skip the uncached per-note `get` RPCs once cancelled.
        let mut recalls = Vec::with_capacity(review.queries.len());
        for query in &review.queries {
            recalls.push(self.review_recall(server, next, query)?);
        }
        let mut notes = Vec::new();
        for id in strong_by_rank(&recalls) {
            if review.asker.gave_up() {
                return Ok(notes);
            }
            if notes.len() == review::MAX_MEMORIES {
                break;
            }
            let arguments = serde_json::json!({ "id": id.0 });
            // hippius-mem's `MemError::NotFound`, which a redacted or forgotten memory gives
            // (https://github.com/thenervelab/hippius-mem/blob/db9261b/hippius-mem-core/src/error.rs#L15).
            let gone = format!("note {} not found", id.0);
            let done = self.perform(
                server,
                next,
                Resend::OnExit,
                |server, deadline| match server.call_tool::<Note>("get", &arguments, deadline) {
                    Ok(note) => Ok(Some(note)),
                    Err(CallError::Refused(message)) if message == gone => Ok(None),
                    Err(error) => Err(error),
                },
            );
            if let Some(note) = self.found(done)? {
                notes.push(MemoryNote {
                    id: id.0,
                    kind: note.kind,
                    author: note.author,
                    summary: note.summary,
                    body: note.body,
                });
            }
        }

        Ok(notes)
    }

    /// The recall for `query`: the one kept, else a call, whose answer is kept as a page's
    /// recall is.
    fn review_recall(
        &self,
        server: &mut Option<Running>,
        next: &Next,
        query: &str,
    ) -> std::result::Result<Recall, String> {
        let kept = {
            let inner = self.lock();
            let current = inner.calls.epoch == next.epoch;
            match inner.calls.recalls.get(query) {
                Some(Ok(recall)) if current => Some(recall.clone()),
                // A failure stays for the page to read once.
                Some(_) | None => None,
            }
        };
        if let Some(recall) = kept {
            return Ok(recall);
        }

        let arguments = RecallArguments {
            text: query,
            repo: next.project.repo.as_deref(),
        };
        let done = self.perform(server, next, Resend::OnExit, |server, deadline| {
            server.call_tool("recall", &arguments, deadline)
        });
        let recall: Recall = self.found(done)?;

        let mut inner = self.lock();
        if inner.calls.epoch == next.epoch {
            inner
                .calls
                .recalls
                .insert(query.to_owned(), Ok(recall.clone()));
        }

        Ok(recall)
    }

    /// What a review's call found, or why it found nothing.
    fn found<T>(&self, done: Done<T>) -> std::result::Result<T, String> {
        match done {
            Done::Found(found) => Ok(found),
            Done::Failed(error) => Err(error),
            Done::Unusable => Err(self.stopped_why()),
        }
    }

    /// Runs `job`'s remember, then marks its note with the memory's id, with no lock held, as
    /// soon as the memory exists: `review.lock` is an innermost lock (module docs, "Lock
    /// order"), and a page that closed the dialog before its next ask would otherwise leave
    /// the note unmarked.
    fn run_remember(&self, server: &mut Option<Running>, next: &Next, job: &RememberJob) {
        let arguments = RememberArguments {
            note_type: job.note_type,
            summary: &job.summary,
            body: &job.body,
            repo: &job.repo,
            tags: job.path.as_deref().map(|path| [path_tag(path)]),
            force: job.force,
        };

        let mut done = self.perform(server, next, Resend::Never, |server, deadline| {
            let raw: RawRemembered = server.call_tool("remember", &arguments, deadline)?;
            let id = MemoryId::parse(&raw.id).map_err(|_| {
                CallError::Unreadable(format!(
                    "hippius-mem's remember: {:?} is not a memory id",
                    raw.id
                ))
            })?;
            Ok(Remembered {
                id,
                repo: raw.repo,
                note_error: None,
            })
        });
        if let (Done::Found(remembered), Some(note)) = (&mut done, &job.note) {
            match notes::remember(&next.project.handle, note, remembered.id.clone()) {
                // Deleted since the Save: the memory stays, and there is no note to mark.
                Ok(_) | Err(Error::NoSuchNote { .. }) => {}
                Err(error) => remembered.note_error = Some(error_chain(&error)),
            }
        }
        // Stored whatever became of the epoch: a check that ended meanwhile (`Calls::reset`)
        // must not drop the answer to a write the server may have made, or the page's next ask
        // would queue it again. Only another project or a closed window drop it: no page asks
        // for it then.
        let mut inner = self.lock();
        let same_project = inner.is_open(&next.project.root);
        let calls = &mut inner.calls;
        calls.running = None;
        if same_project && !calls.closed {
            let answer = match done {
                Done::Found(found) => Ok(found),
                Done::Failed(error) => Err(error),
                // Nothing was sent: the server could not start or answer its handshake.
                Done::Unusable => Err(format!(
                    "{PROGRAM} could not be asked, so nothing was written: see Team memory in \
                     Settings"
                )),
            };
            // The next recall and read include the new memory, or the one hippius-mem
            // reinforced.
            if answer.is_ok() {
                calls.clear_caches();
            }
            calls
                .remembered
                .insert(job.clone(), (Instant::now(), answer));
        }
        self.shared.changed.notify_all();
    }

    /// Runs `call` on the server, starting one first when none runs, and restarting it once
    /// when it exits (module docs), unless it exited during a call `resend` says is never sent
    /// twice. Such a death still counts towards halting the server.
    fn perform<T>(
        &self,
        server: &mut Option<Running>,
        next: &Next,
        resend: Resend,
        mut call: impl FnMut(&mut Server, Instant) -> std::result::Result<T, CallError>,
    ) -> Done<T> {
        let mut restarted = false;
        loop {
            let (stderr, during_call) = match self.attempt(server, next, &mut call) {
                Ok(found) => {
                    self.lock().calls.cold_timeouts = 0;
                    return Done::Found(found);
                }
                Err(Failure::Done(done)) => return done,
                Err(Failure::TimedOut(limit)) => {
                    self.stop(server.take());
                    return Done::Failed(format!(
                        "{PROGRAM} did not answer within {}",
                        duration_words(limit)
                    ));
                }
                Err(Failure::CallTimedOut(limit, fresh)) => {
                    self.stop(server.take());
                    // Stopped mid-call, a save may have been written: saying so, whatever else
                    // is said, keeps the engineer from saving it a second time.
                    let written = if resend == Resend::Never {
                        "; the save may have been written, so check the Memory tab before saving \
                         again"
                    } else {
                        ""
                    };
                    if fresh && let Some(halted) = self.timed_out_cold(next.epoch) {
                        return Done::Failed(format!("{halted}{written}"));
                    }
                    return Done::Failed(format!(
                        "{PROGRAM} did not answer within {}{written}",
                        duration_words(limit)
                    ));
                }
                Err(Failure::Exited(stderr)) => (stderr, false),
                Err(Failure::CallExited(stderr)) => (stderr, true),
            };
            self.stop(server.take());
            let death = self.died(next.epoch, "exited", &stderr);
            if during_call && resend == Resend::Never {
                return Done::Failed(format!(
                    "{PROGRAM} exited during the save: it may have been written; check the \
                     Memory tab before saving again"
                ));
            }
            match death {
                Death::Restart if !restarted => restarted = true,
                Death::Restart => return Done::Failed(exited(&stderr)),
                Death::Halted(error) => return Done::Failed(error),
                Death::Stopped => return Done::Unusable,
            }
        }
    }

    /// Runs `call` once, on the server, starting one first when none runs. One deadline covers
    /// the start and the call: [`FIRST_CALL_TIMEOUT`] on a server that has answered none yet, as
    /// the call before may have given way during its warmup, else [`CALL_TIMEOUT`].
    fn attempt<T>(
        &self,
        server: &mut Option<Running>,
        next: &Next,
        call: &mut impl FnMut(&mut Server, Instant) -> std::result::Result<T, CallError>,
    ) -> std::result::Result<T, Failure<T>> {
        let is_down = server.is_none();
        let fresh = is_down || !self.lock().calls.answered;
        let limit = if fresh {
            self.first_call_timeout
        } else {
            self.call_timeout
        };
        let deadline = Instant::now() + limit;

        let failure = |error| match error {
            // Exited before the request reached it, while idle: a death before the call, which
            // a save survives too, sent once more to a new server.
            CallError::Exited { stderr } | CallError::NotSent { stderr } => Failure::Exited(stderr),
            CallError::TimedOut => Failure::TimedOut(limit),
            CallError::Late => Failure::Done(Done::Failed(format!(
                "{PROGRAM} did not answer within {}",
                duration_words(limit)
            ))),
            // Never shown: who gave way drops it.
            CallError::GaveWay => Failure::Done(Done::Failed("gave way".to_owned())),
            CallError::Refused(message) | CallError::Unreadable(message) => {
                Failure::Done(Done::Failed(message))
            }
        };

        if is_down {
            let running = self.spawn_server(next)?;
            let running = server.insert(running);
            if let Err(error) = self.handshake(running, next, deadline) {
                self.stop(server.take());

                return Err(match error {
                    None => Failure::Done(Done::Unusable),
                    Some(error @ (CallError::Exited { .. } | CallError::NotSent { .. })) => {
                        failure(error)
                    }
                    // A handshake that hangs: the second in a row halts the server.
                    Some(CallError::TimedOut) => match self.timed_out_cold(next.epoch) {
                        None => failure(CallError::TimedOut),
                        Some(halted) => Failure::Done(Done::Failed(halted)),
                    },
                    // A server that refuses its handshake counts as one that died, so the second
                    // within the window halts it, rather than every task starting one more.
                    Some(error) => match self.died(next.epoch, "failed to start", "") {
                        Death::Restart => failure(error),
                        Death::Halted(halted) => Failure::Done(Done::Failed(halted)),
                        Death::Stopped => Failure::Done(Done::Unusable),
                    },
                });
            }
        }

        let running = server.as_mut().expect("a server was started above");

        let found = call(&mut running.server, deadline);
        if matches!(found, Ok(_) | Err(CallError::Refused(_))) {
            self.lock().calls.answered = true;
        }

        found.map_err(|error| match error {
            // Told apart from an exit or a timeout before the call: the request may have
            // reached the server.
            CallError::Exited { stderr } => Failure::CallExited(stderr),
            CallError::TimedOut => Failure::CallTimedOut(limit, fresh),
            other => failure(other),
        })
    }

    /// Starts a server for `next`'s project and publishes its pid at once (module docs, "Lock
    /// order"), so closing the window or opening another project stops it even while its
    /// handshake hangs. A server that cannot start says why in the state's health.
    fn spawn_server<T>(&self, next: &Next) -> std::result::Result<Running, Failure<T>> {
        let search_path = self.agents.wait();
        let Some(path) = find(&search_path) else {
            self.unusable(next, Health::Missing);

            return Err(Failure::Done(Done::Unusable));
        };

        let at = Place {
            search_path: &search_path,
            dir: &next.project.root,
        };
        let command = match self.command(&path, &at, &[]) {
            Ok(command) => command,
            Err(why) => {
                self.unusable(next, Health::Unconfigured(why));

                return Err(Failure::Done(Done::Unusable));
            }
        };

        let server = match Server::spawn(command) {
            Ok(server) => server,
            // Removed between the search and the start.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.unusable(next, Health::Missing);

                return Err(Failure::Done(Done::Unusable));
            }
            Err(error) => {
                let error = format!("cannot start {}: {error}", path.display());

                return Err(Failure::Done(Done::Failed(error)));
            }
        };

        let mut inner = self.lock();
        if inner.calls.closed || inner.calls.epoch != next.epoch {
            drop(inner);
            drop(server);

            return Err(Failure::Done(Done::Unusable));
        }

        inner.calls.server = Some(server.pid());
        inner.calls.answered = false;

        Ok(Running {
            server,
            epoch: next.epoch,
            path,
        })
    }

    /// Runs `running`'s MCP handshake by `deadline`. On failure, what the caller makes of the
    /// call's error, or `None` when the health now says why (no configuration, or a server
    /// that lacks a tool); the caller stops the server either way.
    fn handshake(
        &self,
        running: &mut Running,
        next: &Next,
        deadline: Instant,
    ) -> std::result::Result<(), Option<CallError>> {
        match running.server.handshake(deadline) {
            Ok(()) => Ok(()),
            Err(StartError::Failed(
                CallError::Exited { stderr } | CallError::NotSent { stderr },
            )) if stderr.contains(NO_CONFIGURATION) => {
                self.unusable(next, Health::Unconfigured(stderr));
                Err(None)
            }
            Err(StartError::Failed(error)) => Err(Some(error)),
            Err(StartError::Incompatible { missing, server }) => {
                let search_path = self.agents.wait();
                let at = Place {
                    search_path: &search_path,
                    dir: &next.project.root,
                };
                let version = self.version(&running.path, &at).unwrap_or(server);
                let health = Health::Incompatible {
                    server_version: version,
                    missing,
                };
                self.unusable(next, health);
                Err(None)
            }
        }
    }

    /// The version `hippius-mem --version` prints, without the program's name; `None` when it
    /// prints none.
    fn version(&self, path: &Path, at: &Place<'_>) -> Option<String> {
        let command = self.command(path, at, &["--version"]).ok()?;
        let Outcome::Exited {
            code: Some(0),
            stdout,
            ..
        } = run(command, VERSION_TIMEOUT, &self.shared.children)
        else {
            return None;
        };
        let version = stdout.strip_prefix(PROGRAM).unwrap_or(&stdout).trim();

        (!version.is_empty()).then(|| version.to_owned())
    }

    /// Records that the server cannot serve: no task is run until a new check.
    fn unusable(&self, next: &Next, health: Health) {
        let mut inner = self.lock();
        if !inner.calls.closed && inner.calls.epoch == next.epoch {
            inner.calls.health = health;
            // Each would fail the same way; the page's next ask reads the health.
            inner.calls.queue.clear();
        }
    }

    /// What the server's exit means: it was stopped (another project, the window closing), or
    /// it died, once or twice within the window (module docs).
    fn died(&self, epoch: u64, how: &str, stderr: &str) -> Death {
        let mut inner = self.lock();
        let calls = &mut inner.calls;
        if calls.closed || calls.epoch != epoch {
            return Death::Stopped;
        }

        let now = Instant::now();
        let again = calls
            .last_death
            .is_some_and(|last| now.duration_since(last) < self.restart_window);
        calls.last_death = Some(now);
        if !again {
            return Death::Restart;
        }

        let error = format!(
            "{PROGRAM} {how} twice within {}, and is not started again until Check in \
             Settings{}",
            duration_words(self.restart_window),
            last_words(stderr)
        );
        calls.health = Health::Halted(error.clone());
        calls.queue.clear();

        Death::Halted(error)
    }

    /// Counts a server that ran out of [`FIRST_CALL_TIMEOUT`] at its handshake or first call
    /// (module docs): the second in a row halts it until a new check, and is the error to give.
    fn timed_out_cold(&self, epoch: u64) -> Option<String> {
        let mut inner = self.lock();
        let calls = &mut inner.calls;
        if calls.closed || calls.epoch != epoch {
            return None;
        }

        calls.cold_timeouts += 1;
        if calls.cold_timeouts < 2 {
            return None;
        }

        let error = format!(
            "{PROGRAM} did not answer within {} twice in a row on starting, and is not started \
             again until Check in Settings",
            duration_words(self.first_call_timeout)
        );
        calls.health = Health::Halted(error.clone());
        calls.queue.clear();

        Some(error)
    }

    /// The task running ended, with nothing to store.
    fn ended(&self) {
        self.lock().calls.running = None;
        self.shared.changed.notify_all();
    }

    /// Stores what a task found, unless the project changed while it ran.
    fn store<T>(&self, next: &Next, done: Done<T>, put: impl FnOnce(&mut Calls, Answer<T>)) {
        let mut inner = self.lock();
        let calls = &mut inner.calls;
        calls.running = None;
        if calls.epoch == next.epoch {
            match done {
                Done::Found(found) => put(calls, Ok(found)),
                Done::Failed(error) => put(calls, Err(error)),
                Done::Unusable => {}
            }
        }
        self.shared.changed.notify_all();
    }

    /// Ends `server`: its pid is cleared under the lock before it is reaped (module docs,
    /// "Lock order").
    fn stop(&self, server: Option<Running>) {
        let Some(running) = server else { return };
        self.lock().calls.server = None;
        drop(running);
    }
}

/// A memory's id, checked: `mem_` and one or more digits or capital letters, as hippius-mem
/// writes them (a ULID). Nothing else reaches a call.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct MemoryId(String);

impl MemoryId {
    /// # Errors
    ///
    /// [`Error::BadRequest`] for anything that is not such an id.
    pub(crate) fn parse(raw: &str) -> Result<Self> {
        let valid = raw.strip_prefix("mem_").is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase())
        });
        if !valid {
            return Err(Error::BadRequest(format!(
                "memory id {raw:?}: expected mem_ and digits or capital letters"
            )));
        }
        Ok(Self(raw.to_owned()))
    }
}

impl Serialize for MemoryId {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// Checked as [`MemoryId::parse`] checks: an id read from a file a hand edit can change is no
/// more trusted than one from a request.
impl<'de> Deserialize<'de> for MemoryId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(de::Error::custom)
    }
}

/// What kind of fact a memory holds, as hippius-mem's `remember` names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum NoteType {
    Decision,
    Convention,
    Gotcha,
    Reference,
    /// What a request that names none gets: the kind that claims the least.
    #[default]
    Context,
}

/// Where a memory is written: the open repository's part of team memory, or the whole team's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum MemoryScope {
    Repo,
    Global,
}

/// The body of `POST /api/memory/remember`: the text the Remember dialog shows, sent as it is,
/// and the note it was drafted from, if any. Its `Debug` output leaves the text out.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RememberRequest {
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    note_type: NoteType,
    summary: String,
    body: String,
    scope: MemoryScope,
    /// The file the memory shows beside in the code: only for the repository's own scope.
    #[serde(default)]
    path: Option<String>,
    /// Writes a summary hippius-mem refused as a near-duplicate: the dialog's "Save anyway".
    #[serde(default)]
    force: bool,
}

impl RememberRequest {
    /// The write this request asks for, checked on the caller's thread before anything is
    /// queued: a summary and a body that are not blank and within their limits, a note that
    /// exists, and the scope as hippius-mem names it. Runs `git` once for the repository's
    /// name ([`Repo::memory_name`]), and reads the review file when a note is named. The text
    /// is kept as sent, never trimmed: the dialog shows exactly what is written.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] for a blank or too long summary or body, and for the repository's
    /// scope when it has no `origin` remote, which names it, and for a file named with the whole
    /// team's scope; as [`notes::exists`] for the note, and [`Repo::check_path`] for the file.
    pub(crate) fn into_job(self, repo: &Repo) -> Result<RememberJob> {
        for (field, text, limit) in [
            ("summary", &self.summary, SUMMARY_WRITE_LIMIT),
            ("body", &self.body, BODY_WRITE_LIMIT),
        ] {
            if text.trim().is_empty() {
                return Err(Error::BadRequest(format!("the memory's {field} is blank")));
            }
            if text.len() > limit {
                return Err(Error::BadRequest(format!(
                    "the memory's {field} is {} bytes, over the limit of {limit}",
                    text.len()
                )));
            }
        }
        if let Some(note) = &self.note {
            notes::exists(repo, note)?;
        }
        if let Some(path) = &self.path {
            // The whole team's memory names no repository, so nothing says whose file it is.
            if self.scope == MemoryScope::Global {
                return Err(Error::BadRequest(
                    "a memory for the whole team is tied to no file".to_owned(),
                ));
            }

            repo.check_path(path)?;
        }
        let repo = match self.scope {
            MemoryScope::Repo => repo.memory_name().ok_or_else(|| {
                Error::BadRequest(
                    "the repository has no origin remote, which names it in team memory: save \
                     the memory for the whole team instead"
                        .to_owned(),
                )
            })?,
            MemoryScope::Global => "global".to_owned(),
        };

        Ok(RememberJob {
            note: self.note,
            note_type: self.note_type,
            summary: self.summary,
            body: self.body,
            repo,
            path: self.path,
            force: self.force,
        })
    }
}

impl fmt::Debug for RememberRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RememberRequest")
            .field("note", &self.note)
            .field("note_type", &self.note_type)
            .field("scope", &self.scope)
            .field("path", &self.path)
            .field("force", &self.force)
            .finish_non_exhaustive()
    }
}

/// A remember the memory thread runs: a [`RememberRequest`] checked, with the repository named
/// as hippius-mem names it (`global` for the whole team's). Also the key its answer is kept
/// under, so asking again with the same text while it runs queues nothing. Its `Debug` output
/// leaves the text out.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct RememberJob {
    note: Option<String>,
    note_type: NoteType,
    summary: String,
    body: String,
    repo: String,
    path: Option<String>,
    force: bool,
}

impl fmt::Debug for RememberJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RememberJob")
            .field("note", &self.note)
            .field("note_type", &self.note_type)
            .field("repo", &self.repo)
            .field("path", &self.path)
            .field("force", &self.force)
            .finish_non_exhaustive()
    }
}

/// What a remember wrote: the memory's id and the scope hippius-mem wrote it to, and why the
/// note it was drafted from could not be marked with it, when it could not.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Remembered {
    id: MemoryId,
    repo: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    note_error: Option<String>,
}

/// A route's answer, as the page reads it: `state` names the variant.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub(crate) enum Reply<T> {
    /// Asked; ask again.
    Pending,
    Ready(T),
    /// hippius-mem cannot run here; `message` says why, in its words when it gave some.
    Unavailable {
        reason: UnavailableReason,
        message: String,
    },
    /// This hippius-mem lacks the tools `missing`.
    #[serde(rename_all = "camelCase")]
    Incompatible {
        server_version: String,
        postil_version: &'static str,
        missing: Vec<&'static str>,
    },
    Failed {
        error: String,
    },
}

impl<T> Reply<T> {
    /// The reply with what was found changed by `change`.
    pub(crate) fn map<U>(self, change: impl FnOnce(T) -> U) -> Reply<U> {
        match self {
            Self::Pending => Reply::Pending,
            Self::Ready(found) => Reply::Ready(change(found)),
            Self::Unavailable { reason, message } => Reply::Unavailable { reason, message },
            Self::Incompatible {
                server_version,
                postil_version,
                missing,
            } => Reply::Incompatible {
                server_version,
                postil_version,
                missing,
            },
            Self::Failed { error } => Reply::Failed { error },
        }
    }
}

/// Why the memory server cannot be asked, for the page to say what to do:
/// `Missing` when it is not installed on PATH, `Unconfigured` when it is but is not set up.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum UnavailableReason {
    Missing,
    Unconfigured,
}

/// What a call found, or why it failed.
type Answer<T> = std::result::Result<T, String>;

impl<T> From<Answer<T>> for Reply<T> {
    fn from(answer: Answer<T>) -> Self {
        match answer {
            Ok(found) => Self::Ready(found),
            Err(error) => Self::Failed { error },
        }
    }
}

/// The open project, as the program runs in it.
#[derive(Debug, Clone)]
struct Project {
    root: PathBuf,
    /// The repository's name in hippius-mem ([`Repo::memory_name`]).
    repo: Option<String>,
    /// The repository itself, whose review file a remember marks ([`notes::remember`]).
    handle: Arc<Repo>,
}

/// A call the memory thread runs.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Task {
    Recall(Query),
    /// The memories tied to the file at this path ([`Memory::tied_to`]).
    Tied(String),
    Detail(MemoryId),
    History(MemoryId),
    /// The memories `ids`, tied to the open file `path`, read before one is opened.
    Texts {
        path: String,
        ids: Vec<MemoryId>,
    },
    Refresh,
    Remember(RememberJob),
    Review(ReviewRecall),
    HubRecall(HubRecallTask),
    Taste(TasteTask),
}

impl Task {
    /// The file a page's recall is for.
    fn file(&self) -> Option<&str> {
        match self {
            Self::Recall(query) => query.file.as_deref(),
            Self::Tied(path) | Self::Texts { path, .. } => Some(path),
            Self::Detail(_)
            | Self::History(_)
            | Self::Refresh
            | Self::Remember(_)
            | Self::Review(_)
            | Self::HubRecall(_)
            | Self::Taste(_) => None,
        }
    }

    /// Whether every other task goes before it, and it is given up on when one comes (module
    /// docs).
    fn gives_way(&self) -> bool {
        matches!(self, Self::History(_) | Self::Texts { .. })
    }

    /// The [`Asker::id`] of a task a caller waits on.
    fn asker_id(&self) -> Option<u64> {
        match self {
            Self::Review(review) => Some(review.asker.id),
            Self::HubRecall(hub) => Some(hub.asker.id),
            Self::Taste(taste) => Some(taste.asker.id),
            Self::Recall(_)
            | Self::Tied(_)
            | Self::Detail(_)
            | Self::History(_)
            | Self::Texts { .. }
            | Self::Refresh
            | Self::Remember(_) => None,
        }
    }
}

/// A caller that waits for a task's answer, as the memory thread sees it. Equal only to
/// itself, by `id`: two reviews of the same work each wait on their own answer.
#[derive(Clone)]
struct Asker<T> {
    /// [`Calls::asked`] when it asked.
    id: u64,
    reply: mpsc::SyncSender<T>,
    cancelled: Arc<AtomicBool>,
}

impl<T> Asker<T> {
    fn gave_up(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn answer(&self, found: T) {
        // Fails only when the caller stopped waiting, or never waited, and dropped its end: no
        // one reads the answer then. The one send on a channel of one never finds it full.
        drop(self.reply.try_send(found));
    }
}

impl<T> PartialEq for Asker<T> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl<T> Eq for Asker<T> {}

impl<T> fmt::Debug for Asker<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Asker")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// The caller's own side of an [`Asker`], which [`Memory::wait_for`] waits on.
struct Asked<T> {
    id: u64,
    answer: mpsc::Receiver<T>,
    cancelled: Arc<AtomicBool>,
}

/// A review's recall ([`Memory::recall_review`]): its queries, each cut. Its `Debug` counts
/// them: they quote the engineer's notes.
#[derive(Clone, PartialEq, Eq)]
struct ReviewRecall {
    queries: Vec<String>,
    asker: Asker<Answer<Vec<MemoryNote>>>,
}

/// A Hub or Planning recall routed through the persistent stdio MCP server. Its `Debug` leaves
/// the query out.
#[derive(Clone, PartialEq, Eq)]
struct HubRecallTask {
    query: String,
    repo: Option<String>,
    limit: usize,
    asker: Asker<Answer<Vec<HubMemoryHit>>>,
}

/// The team's coding taste found for the sample file names `samples`, at `at`: `None` when
/// hippius-mem has no profile for them.
struct KeptTaste {
    samples: Vec<String>,
    at: Instant,
    text: Option<String>,
}

/// The team's coding taste for a prompt ([`Memory::taste`]): a sample file name per language.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TasteTask {
    samples: Vec<String>,
    asker: Asker<Option<String>>,
}

impl fmt::Debug for HubRecallTask {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HubRecallTask")
            .field("asker", &self.asker)
            .field("repo", &self.repo)
            .finish_non_exhaustive()
    }
}

impl fmt::Debug for ReviewRecall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReviewRecall")
            .field("asker", &self.asker)
            .field("queries", &self.queries.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Query {
    /// What is recalled for, and the key its answer is kept under.
    text: String,
    /// The file it was asked for while open, for a file's recall.
    file: Option<String>,
}

/// The memory server's tasks and answers, in the state's lock (module docs).
#[derive(Default)]
struct Calls {
    /// Whether the memory thread was started; it runs until `closed`.
    worker: bool,
    closed: bool,
    /// Counts the projects opened. A task's answer is stored only in the epoch it was taken
    /// in, and a server of an older one is stopped.
    epoch: u64,
    /// The file the page shows, the only one with recalls queued ([`Calls::show`]).
    open_file: Option<String>,
    /// At most [`QUEUE_CAP`] tasks, each once, none of them `running`.
    queue: VecDeque<Task>,
    running: Option<Task>,
    recalls: Kept<String, Answer<Recall>, ANSWERS_CAP>,
    /// The memories tied to a file, by its path.
    tied: Kept<String, Answer<Recall>, ANSWERS_CAP>,
    details: Kept<MemoryId, Answer<Detail>, ANSWERS_CAP>,
    histories: Kept<MemoryId, Answer<Changes>, ANSWERS_CAP>,
    /// The last refresh's ending and when it ended, until read, or until [`UNREAD_LIMIT`]
    /// passed.
    refreshed: Option<(Instant, Answer<Refreshed>)>,
    /// Each remember's ending and when it ended, until read once ([`Memory::remember`]), or
    /// until [`UNREAD_LIMIT`] passed.
    remembered: Kept<RememberJob, (Instant, Answer<Remembered>), REMEMBERED_CAP>,
    /// Counts the tasks a caller waits on, to tell each apart ([`Asker::id`]).
    asked: u64,
    /// The team's coding taste last found, for [`TASTE_FRESH`] ([`Memory::taste`]).
    taste: Option<KeptTaste>,
    health: Health,
    /// When the server last exited on its own (module docs).
    last_death: Option<Instant>,
    /// Servers in a row that ran out of [`FIRST_CALL_TIMEOUT`] on starting (module docs).
    cold_timeouts: u32,
    /// The running server's pid, while the memory thread has not reaped it.
    server: Option<u32>,
    /// Whether the last server started has answered a call, its warmup over.
    answered: bool,
}

impl Calls {
    /// Whether a server runs that need not warm up first.
    fn is_warm(&self) -> bool {
        self.server.is_some() && self.answered
    }

    fn clear_caches(&mut self) {
        self.recalls.clear();
        self.tied.clear();
        self.details.clear();
        self.histories.clear();
        self.taste = None;
    }

    /// Forgets what made the server unusable, and the answers kept: a new check. Starts a new
    /// epoch, so nothing begun before it stores an answer or a health, and its server stops.
    fn reset(&mut self) {
        self.new_epoch();
        self.last_death = None;
        self.recheck(Instant::now());
    }

    /// Nothing begun before now stores an answer or a health, and the server stops.
    fn new_epoch(&mut self) {
        self.epoch += 1;
    }

    /// Forgets what made the server unusable, and the answers kept, leaving the server and
    /// what it is doing alone. Preserves any server death recorded *after* `started` so a
    /// background check completing mid-restart cannot erase the first death of a crash loop.
    fn recheck(&mut self, started: Instant) {
        self.health = Health::Usable;
        if self.last_death.is_some_and(|at| at < started) {
            self.last_death = None;
        }
        self.cold_timeouts = 0;
        self.clear_caches();
    }

    /// Another project opened: everything of the last one goes, its server first.
    fn switch(&mut self) {
        self.reset();
        self.queue.clear();
        self.open_file = None;
        self.refreshed = None;
        self.remembered.clear();
        self.kill_server();
    }

    /// Kills the running server's group, which the memory thread then reaps.
    fn kill_server(&self) {
        if let Some(pid) = self.server {
            child::kill_group(pid);
        }
    }

    /// The page shows the file at `path` from now on. The recalls queued for another file go: no
    /// page waits for them, and the open file's would wait behind each.
    fn show(&mut self, path: &str) {
        if self.open_file.as_deref() == Some(path) {
            return;
        }

        self.open_file = Some(path.to_owned());
        self.queue
            .retain(|task| task.file().is_none_or(|file| file == path));
    }

    /// Takes the task to run next: the oldest that does not give way, else a history, which a
    /// dialog shows, else the oldest.
    fn next(&mut self) -> Option<Task> {
        let is_history = |task: &Task| matches!(task, Task::History(_));
        let first = self.queue.iter().position(|task| !task.gives_way());
        let first = first.or_else(|| self.queue.iter().position(is_history));

        self.queue.remove(first.unwrap_or(0))
    }

    /// Whether a task that gives way, running now, should: another waits, or its project closed. A
    /// history does for a newer one too: the page shows one memory at a time.
    fn is_wanted_elsewhere(&self) -> bool {
        let is_wanted = |task: &Task| !matches!(task, Task::Texts { .. });

        self.closed || self.queue.iter().any(is_wanted)
    }

    /// Queues the texts of the memories `recall` found tied to `path` that are not known, unless
    /// some of the file's are being read already.
    fn read_ahead(&mut self, path: &str, recall: &Recall) {
        let is_texts = |task: &Task| matches!(task, Task::Texts { path: of, .. } if of == path);
        if self.running.iter().chain(&self.queue).any(is_texts) {
            return;
        }

        let ids = recall
            .pointers
            .iter()
            .filter_map(|pointer| MemoryId::parse(&pointer.id).ok())
            .filter(|id| self.details.get(id).is_none())
            .collect();

        self.queue_texts(path, ids);
    }

    /// Queues the memories `ids` of `path` to be read ahead, while it is the open file. Never
    /// makes room in a full queue: nobody waits for them.
    fn queue_texts(&mut self, path: &str, ids: Vec<MemoryId>) {
        let is_open = self.open_file.as_deref() == Some(path);
        if ids.is_empty() || !is_open || self.queue.len() >= QUEUE_CAP {
            return;
        }

        self.enqueue(Task::Texts {
            path: path.to_owned(),
            ids,
        });
    }

    /// Whether the memory `id` is being read ahead now, which a click on it waits for.
    fn is_reading_ahead(&self, id: &MemoryId) -> bool {
        matches!(&self.running, Some(Task::Texts { ids, .. })
            if ids.iter().take(GET_LIMIT).any(|each| each == id))
    }

    /// Queues `task` unless it is queued or running already. A full queue drops one first:
    /// the oldest recall or read that is not for the open file, else the oldest that is. A
    /// refresh, a remember and a review's recall are never dropped: each is a click the page,
    /// or a stage's start, waits on, and a dropped remember would lose the engineer's text.
    /// Returns false, queuing nothing, when the queue is full of those.
    fn enqueue(&mut self, task: Task) -> bool {
        if self.running.as_ref() == Some(&task) || self.queue.contains(&task) {
            return true;
        }
        if let Task::Detail(id) = &task
            && self.is_reading_ahead(id)
        {
            return true;
        }
        // The memory shown before is not any more: a page still waiting for it asks again.
        if matches!(task, Task::History(_)) {
            self.queue
                .retain(|queued| !matches!(queued, Task::History(_)));
        }

        if self.queue.len() == QUEUE_CAP {
            let droppable = |queued: &Task| match queued {
                Task::Recall(_)
                | Task::Tied(_)
                | Task::Detail(_)
                | Task::History(_)
                | Task::Texts { .. }
                | Task::HubRecall(_)
                | Task::Taste(_) => true,
                Task::Refresh | Task::Remember(_) | Task::Review(_) => false,
            };
            let of_no_file = |queued: &Task| droppable(queued) && queued.file().is_none();
            let found = self.queue.iter().position(of_no_file);
            let Some(index) = found.or_else(|| self.queue.iter().position(droppable)) else {
                return false;
            };
            self.queue.remove(index);
        }

        self.queue.push_back(task);

        true
    }
}

impl fmt::Debug for Calls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Sizes only: the answers are teammates' notes.
        f.debug_struct("Calls")
            .field("worker", &self.worker)
            .field("closed", &self.closed)
            .field("epoch", &self.epoch)
            .field("queued", &self.queue.len())
            .field("running", &self.running.is_some())
            .field("recalls", &self.recalls.len())
            .field("details", &self.details.len())
            .field("remembered", &self.remembered.len())
            .field("health", &self.health)
            .field("server", &self.server)
            .finish_non_exhaustive()
    }
}

/// Whether the server can be asked.
#[derive(Debug, Clone, Default)]
enum Health {
    #[default]
    Usable,
    Missing,
    /// It found no configuration; its message.
    Unconfigured(String),
    Incompatible {
        server_version: String,
        missing: Vec<&'static str>,
    },
    /// It exited twice within the window; the error the page shows.
    Halted(String),
}

impl Health {
    /// What every call answers while the server cannot be asked; `None` when it can.
    fn reply<T>(&self) -> Option<Reply<T>> {
        Some(match self {
            Self::Usable => return None,
            Self::Missing => Reply::Unavailable {
                reason: UnavailableReason::Missing,
                message: format!("{PROGRAM} is not installed on PATH"),
            },
            Self::Unconfigured(message) => Reply::Unavailable {
                reason: UnavailableReason::Unconfigured,
                message: message.clone(),
            },
            Self::Incompatible {
                server_version,
                missing,
            } => Reply::Incompatible {
                server_version: server_version.clone(),
                postil_version: env!("CARGO_PKG_VERSION"),
                missing: missing.clone(),
            },
            Self::Halted(error) => Reply::Failed {
                error: error.clone(),
            },
        })
    }

    /// Why the server cannot be asked, in words, as [`Health::reply`] says it; `None` when it
    /// can.
    fn problem(&self) -> Option<String> {
        Some(match self.reply::<()>()? {
            Reply::Unavailable { message, .. } => message,
            Reply::Incompatible {
                server_version,
                missing,
                ..
            } => format!(
                "this {PROGRAM} ({server_version}) lacks {}",
                missing.join(", ")
            ),
            Reply::Failed { error } => error,
            Reply::Pending | Reply::Ready(()) => {
                unreachable!("a health that is not usable answers why, never pending or ready")
            }
        })
    }
}

/// What the memory thread does next.
enum Wake {
    Closed,
    /// Another project opened: its server stops.
    Moved,
    Task(Next),
}

/// A task taken from the queue, with what it runs in.
struct Next {
    task: Task,
    epoch: u64,
    project: Project,
}

/// The memory thread's server, the epoch it was started in, and its program.
#[derive(Debug)]
struct Running {
    server: Server,
    epoch: u64,
    path: PathBuf,
}

/// How a task ended.
enum Done<T> {
    Found(T),
    Failed(String),
    /// Nothing to store: the server cannot be asked (the health says why), or the project
    /// changed.
    Unusable,
}

/// Why an attempt at a call did not find its answer.
enum Failure<T> {
    /// The server's output ended before the call, at its start or handshake; the end of its
    /// standard error.
    Exited(String),
    /// The server's output ended during the call, which it may have run; as `Exited`.
    CallExited(String),
    /// No answer came within this limit, before the call was sent (at the start or handshake).
    TimedOut(Duration),
    /// No answer came within this limit to the call, which the server may have run; and
    /// whether the server started for it.
    CallTimedOut(Duration, bool),
    Done(Done<T>),
}

/// Whether a call whose server exited during it is sent again, to a server started again
/// ([`Memory::perform`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resend {
    /// A read: asking twice changes nothing.
    OnExit,
    /// A write: hippius-mem may have made it before it exited, and writes are not idempotent,
    /// so a second would write the memory again, or be refused as a near-duplicate of itself.
    Never,
}

/// What a server's exit means (`Memory::died`).
enum Death {
    Restart,
    Halted(String),
    Stopped,
}

#[derive(Serialize)]
struct RecallArguments<'a> {
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo: Option<&'a str>,
}

/// What is recalled for the memories tied to the file `path`, which defines `file`. hippius-mem
/// leaves out a memory far from the query though its tag matches, and has no call that lists a tag
/// whole (0.15.0), so the query is near them all: the repository's name, the path, and every name
/// the file defines. Measured on 2026-12-25 for `src/run.rs`: the path alone found 11 memories, and
/// this 26, the most any query did.
fn tied_query(repo: Option<&str>, path: &str, file: &FileDefinitions) -> String {
    let words: Vec<_> = repo.into_iter().chain([path]).chain(file.names()).collect();

    cut(words.join(" "))
}

/// `recall`'s arguments for the memories tied to a file ([`Memory::tied_to`]).
#[derive(Serialize)]
struct TiedArguments<'a> {
    text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo: Option<&'a str>,
    tags: [String; 1],
    k: u32,
}

/// `taste`'s arguments for the team's coding taste of one language, told by a file's name.
#[derive(Serialize)]
struct TasteArguments<'a> {
    action: &'a str,
    file_path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    repo: Option<&'a str>,
}

/// What a `taste` `get` found: the team's profiles and the engineer's own.
#[derive(Deserialize)]
struct TasteProfiles {
    #[serde(default)]
    profiles: Vec<TasteProfile>,
    #[serde(default)]
    personal_profiles: Vec<TasteProfile>,
}

/// One taste profile: its topic (a language or a category such as `structure`), the
/// repository it overrides for (`global` for the whole team's), and its Markdown rules.
#[derive(Deserialize)]
struct TasteProfile {
    topic: String,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    body: String,
}

/// The tag that ties a memory to the file at `path` in its repository, as hippius-mem's users
/// write it.
fn path_tag(path: &str) -> String {
    format!("path:{path}")
}

/// `remember`'s arguments: what the dialog showed. The only tag is the file it named, so nothing
/// the engineer did not see is sent.
#[derive(Serialize)]
struct RememberArguments<'a> {
    note_type: NoteType,
    summary: &'a str,
    body: &'a str,
    repo: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    tags: Option<[String; 1]>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    force: bool,
}

mod helpers;
#[cfg(test)]
use helpers::user_config_from;
pub(crate) use helpers::{HubMemoryHit, HubRecallRequest, not_ready};
use helpers::{
    Kept, Outcome, Place, cut, duration_words, exit_words, exited, find, hub_hits, last_words,
    parse_backend_toml, parse_cli_recall, run, run_with_stdin, stdio_server, strong_by_rank,
    user_config, validate_cli_arg,
};

/// The environment of the real program in tests: a home of its own, with every variable that
/// would point it elsewhere removed.
#[cfg(test)]
#[derive(Debug, Clone)]
struct Isolation {
    home: PathBuf,
    /// The embedding model's cache: the engineer's when it is there, so a run does not
    /// download 129 MB. hippius-mem takes lock files in it, and downloads the model into it
    /// when the model is missing.
    model_cache: Option<PathBuf>,
}

#[cfg(test)]
impl Isolation {
    fn apply(&self, command: &mut Command) {
        command.env("HOME", &self.home);
        // Any HIPPIUS_MEM_* variable overrides the configuration file, and the XDG ones move
        // it, the vault and the cache out of the home.
        for (key, _) in std::env::vars_os() {
            let key_text = key.to_string_lossy();
            if key_text.starts_with("HIPPIUS_MEM_") || key_text.starts_with("XDG_") {
                command.env_remove(&key);
            }
        }
        command.env_remove("FASTEMBED_CACHE_DIR");
        if let Some(cache) = &self.model_cache {
            command.env("FASTEMBED_CACHE_DIR", cache);
        }
    }
}

#[cfg(test)]
impl Memory {
    /// Replaces how long `doctor` may take.
    pub(crate) fn with_doctor_timeout(mut self, timeout: Duration) -> Self {
        self.doctor_timeout = timeout;
        self
    }

    /// Replaces how long a call to the memory server may take.
    pub(crate) fn with_call_timeout(mut self, timeout: Duration) -> Self {
        self.call_timeout = timeout;
        self
    }

    /// Replaces how long the first call on a new server may take.
    pub(crate) fn with_first_call_timeout(mut self, timeout: Duration) -> Self {
        self.first_call_timeout = timeout;
        self
    }

    /// Replaces how long a refresh's or a save's ending is kept unread.
    pub(crate) fn with_unread_limit(mut self, limit: Duration) -> Self {
        self.unread_limit = limit;
        self
    }

    /// Replaces the window within which a second exit halts the server.
    pub(crate) fn with_restart_window(mut self, window: Duration) -> Self {
        self.restart_window = window;
        self
    }

    /// Replaces how long a prompt waits for the team's coding taste.
    pub(crate) fn with_taste_wait(mut self, wait: Duration) -> Self {
        self.taste_wait = wait;
        self
    }

    /// Replaces how long a review's start waits for its memories.
    pub(crate) fn with_review_wait(mut self, wait: Duration) -> Self {
        self.review_wait = wait;
        self
    }

    /// Waits until `count` tasks are queued, behind the one running: a test then knows a
    /// review's recall is waiting its turn.
    pub(crate) fn wait_queued(&self, count: usize) {
        // Arbitrary, as the site tests' own wait: far above the milliseconds a queue takes.
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.lock().calls.queue.len() < count {
            assert!(Instant::now() < deadline, "{count} tasks were never queued");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Remembers `note` (the arguments of hippius-mem's `remember`) through a server of its
    /// own in `dir`, which exits before this returns, and gives the memory's id. hippius-mem
    /// 0.7.1 has no command that remembers: a test seeds its vault this way.
    pub(crate) fn seed_vault(&self, dir: &Path, note: &serde_json::Value) -> String {
        #[derive(serde::Deserialize)]
        struct Remembered {
            id: String,
        }

        let search_path = self.agents.wait();
        let path = find(&search_path).expect("the test checked that hippius-mem is installed");
        let at = Place {
            search_path: &search_path,
            dir,
        };

        let deadline = Instant::now() + self.call_timeout;
        let command = self
            .command(&path, &at, &[])
            .expect("a test's home names the configuration file");
        let mut server = Server::spawn(command).expect("the server starts");
        server
            .handshake(deadline)
            .expect("the server answers its handshake");
        let remembered: Remembered = server
            .call_tool("remember", note, deadline)
            .expect("hippius-mem remembers the note");

        remembered.id
    }

    /// Waits until the memory thread has run every task queued.
    pub(crate) fn wait_idle(&self) {
        drop(
            self.wait_while(|inner| !inner.calls.queue.is_empty() || inner.calls.running.is_some()),
        );
    }

    /// Runs the program in `home`, reading the embedding model from `model_cache`.
    pub(crate) fn with_home(mut self, home: &Path, model_cache: Option<&Path>) -> Self {
        self.isolation = Some(Isolation {
            home: home.to_owned(),
            model_cache: model_cache.map(Path::to_owned),
        });
        self.config = Ok(home.join(".config/hippius-mem/hippius-mem.toml"));
        self
    }

    /// Waits until `count` jobs have ended, the dropped ones included.
    pub(crate) fn wait_finished(&self, count: u64) {
        drop(self.wait_while(|inner| inner.finished < count));
    }

    /// The state once no job runs, waiting for the latest one. Starts the first check when
    /// none ran.
    pub(crate) fn wait(&self) -> State {
        drop(self.status());
        self.wait_while(|inner| {
            inner.state.is_none()
                || inner.done_job != inner.job
                || inner.setup == Some(Setup::Running)
        })
        .state
        .clone()
        .expect("waited until there is one")
    }

    /// Waits until `busy` is false, and gives the state then, locked.
    fn wait_while(&self, mut busy: impl FnMut(&Inner) -> bool) -> MutexGuard<'_, Inner> {
        self.shared
            .changed
            .wait_while(self.lock(), |inner| busy(inner))
            .unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests;
