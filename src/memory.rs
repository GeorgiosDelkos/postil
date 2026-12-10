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
//! [`QUEUE_CAP`] tasks at most, each once; a full queue drops the oldest recall for a file that is
//! no longer open, then the oldest other recall or read, and never a refresh or a remember. Answers
//! are kept for the session, the latest 256 recalls and 256 reads, a failure only until it is read
//! once, so asking again runs the call again. A refresh or a remember that succeeds, a new check, a
//! set up, a Rescan and another project drop them. A remember's own answer, and a refresh's ending,
//! is read once, failed or not ([`Memory::remember`]): a new click reads it only within
//! [`UNREAD_LIMIT`], so a click long after cannot be answered with an older one's ending, and the
//! page still waiting for it reads it however old, so a hidden window never runs it twice.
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
//! Every recall passes the repository explicitly, named as hippius-mem names it
//! ([`Repo::memory_name`]): a server in a checkout that `hippius-mem init` did not provision
//! binds none (spike S3).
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
//! the repository named explicitly (`global` for the whole team's), and no tags. hippius-mem
//! refuses a near-duplicate summary unless the engineer saves anyway, which passes `force`.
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

use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::hash::Hash;
use std::io::{self, Read, Write as _};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::{Duration, Instant};

use serde::de::{self, Deserializer};
use serde::{Deserialize, Serialize, Serializer};

use crate::acp::{EnvVariable, McpServer};
use crate::agents::{self, Scanner};
use crate::error::{Error, Result, error_chain};
use crate::memory::client::{CallError, Note, RawRemembered, Server, StartError};
pub(crate) use crate::memory::client::{Detail, Recall, Refreshed};
use crate::notes;
use crate::repo::Repo;
use crate::review::{self, MemoryNote};
use crate::settings::TeamMemory;

/// The program's name on the search path.
pub(crate) const PROGRAM: &str = "hippius-mem";

/// How long `doctor` may take. A large production vault (~10k ops) with live S3 encryption and
/// key-check probes was measured at ~18.6 s on 2026-11-29; 60 s gives headroom without hanging.
const DOCTOR_TIMEOUT: Duration = Duration::from_secs(60);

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

/// The most tasks queued for the memory thread. Arbitrary: far above the files an engineer
/// opens in the seconds a slow recall takes, and small enough that the oldest is still wanted.
const QUEUE_CAP: usize = 32;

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
const MAX_OUTPUT: u64 = 64 * 1024;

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
/// last set up (`None` before the first), and the detected storage backend.
#[derive(Debug)]
pub(crate) struct Status {
    pub(crate) state: Option<State>,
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
    children: Mutex<Children>,
}

/// [`Shared::children`]: the process groups of the one-shot commands under way, and whether
/// the window closed, after which a command is ended as soon as it starts. Without it a
/// command running as the app quits would outlive it: its group is its own, so the app's end
/// does not reach it.
#[derive(Debug, Default)]
struct Children {
    groups: std::collections::HashSet<u32>,
    closed: bool,
}

/// Locked only to read a field, replace one whole, or change one with a single std call (a
/// push, an insert, a remove, as `calls` is changed in place); never held while a job or a
/// call runs.
#[derive(Debug, Default)]
struct Inner {
    /// The number of the latest job, 0 before the first.
    job: u64,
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

/// The kinds of setup/check job.
#[derive(Clone)]
enum Job {
    Check,
    Setup,
    UpgradeS3(UpgradeS3Request),
    JoinBundle(String),
}

impl std::fmt::Debug for Job {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Check => f.write_str("Job::Check"),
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
        let (state, setup) = self.state_now();
        Status {
            state,
            setup,
            backend,
        }
    }

    /// The state alone, as [`Memory::status`] gives it and starting a check as it does, without
    /// reading the configuration file for its backend.
    pub(crate) fn state(&self) -> Option<State> {
        self.state_now().0
    }

    /// The state and the last set up, as [`Memory::status`] gives them, without reading the
    /// configuration file for its backend: what the callers that only ask whether hippius-mem
    /// is Ready need.
    fn state_now(&self) -> (Option<State>, Option<Setup>) {
        let (state, setup) = {
            let mut inner = self.lock();
            if inner.job == 0 {
                // A thread that cannot start leaves the job number at 0, so the next call tries
                // again; meanwhile the state is unknown, which the page shows as a check.
                drop(self.start(&mut inner, Job::Check));
            }
            (inner.state.clone(), inner.setup.clone())
        };
        if let Some(path) = state.as_ref().and_then(State::path)
            && !agents::is_executable(path)
        {
            let mut inner = self.lock();
            if inner.state.as_ref().and_then(State::path) == Some(path) {
                inner.state = Some(State::Missing);
            }
            return (inner.state.clone(), inner.setup.clone());
        }
        (state, setup)
    }

    /// Starts a new check: finds the program and runs `doctor`. The state is unknown until it
    /// ends. Does not wait for it.
    ///
    /// # Errors
    ///
    /// - [`Error::MemorySetupRunning`] while a set up runs: its own check follows it.
    /// - [`Error::StartMemory`] when the thread cannot start.
    pub(crate) fn check(&self) -> Result<()> {
        let mut inner = self.lock();
        if inner.setup == Some(Setup::Running) {
            return Err(Error::MemorySetupRunning);
        }
        self.start(&mut inner, Job::Check)
    }

    /// Starts a set up: runs `quickstart --no-wire`, then `doctor`. The state shown before
    /// stays until both end. Does not wait for them.
    ///
    /// # Errors
    ///
    /// - [`Error::MemorySetupRunning`] while another set up runs.
    /// - [`Error::StartMemory`] when the thread cannot start.
    pub(crate) fn setup(&self) -> Result<()> {
        let mut inner = self.lock();
        if inner.setup == Some(Setup::Running) {
            return Err(Error::MemorySetupRunning);
        }
        self.start(&mut inner, Job::Setup)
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
        if let Some(endpoint) = request.endpoint.as_deref() {
            validate_cli_arg("endpoint", endpoint, false)?;
        }
        if let Some(team) = request.team.as_deref() {
            validate_cli_arg("team", team, false)?;
        }
        let mut inner = self.lock();
        if inner.setup == Some(Setup::Running) {
            return Err(Error::MemorySetupRunning);
        }
        self.start(&mut inner, Job::UpgradeS3(request))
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
        let mut inner = self.lock();
        if inner.setup == Some(Setup::Running) {
            return Err(Error::MemorySetupRunning);
        }
        self.start(&mut inner, Job::JoinBundle(bundle))
    }

    /// Reads the non-secret storage backend metadata from the engineer's `hippius-mem.toml`.
    pub(crate) fn detect_backend(&self) -> BackendInfo {
        let Ok(path) = &self.config else {
            return BackendInfo {
                kind: BackendKind::Unknown,
                bucket: None,
                endpoint: None,
                config_path: None,
            };
        };
        let config_path = Some(path.to_string_lossy().into_owned());
        let Ok(text) = std::fs::read_to_string(path) else {
            return BackendInfo {
                kind: BackendKind::Unknown,
                bucket: None,
                endpoint: None,
                config_path,
            };
        };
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
        inner.project = Some(project);
        inner.calls.switch();
        inner.told_not_given = false;
        self.shared.work.notify_all();
        if inner.job == 0 || inner.setup == Some(Setup::Running) {
            return;
        }
        // Fails only when the process is out of threads. The last project's state then stays
        // shown, and Check or Rescan, which report the error, try again.
        drop(self.start(&mut inner, Job::Check));
    }

    /// Starts `job` as the latest one, with the state already locked so two first calls start
    /// one check. On failure, `inner` is left as it was. The thread starts before `inner`
    /// changes, which is safe: it takes the lock only once its job ran, after this returns.
    fn start(&self, inner: &mut Inner, job: Job) -> Result<()> {
        let number = inner.job + 1;
        let memory = self.clone();
        let dir = inner
            .project
            .as_ref()
            .map_or_else(std::env::temp_dir, |project| project.root.clone());
        let name = match job {
            Job::Check => "memory-check",
            Job::Setup | Job::UpgradeS3(_) | Job::JoinBundle(_) => "memory-setup",
        };
        let is_check = matches!(job, Job::Check);
        std::thread::Builder::new()
            .name(name.to_owned())
            .spawn(move || memory.run(&job, number, &dir))
            .map_err(Error::StartMemory)?;
        inner.job = number;
        if is_check {
            inner.state = None;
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
    fn run(&self, job: &Job, number: u64, dir: &Path) {
        // Blocks until the login shell has said where programs are, a few seconds at most
        // and only once per app.
        let search_path = self.agents.wait();
        let program = find(&search_path);
        let at = Place {
            search_path: &search_path,
            dir,
        };
        let setup = match (job, &program) {
            (Job::Check, _) => None,
            (_, None) => Some(Setup::Failed {
                error: format!("{PROGRAM} is not installed on PATH"),
            }),
            (Job::Setup, Some(path)) => Some(self.quickstart(path, &at)),
            (Job::UpgradeS3(request), Some(path)) => Some(self.run_upgrade_s3(path, &at, request)),
            (Job::JoinBundle(bundle), Some(path)) => Some(self.run_join_bundle(path, &at, bundle)),
        };
        let state = match program {
            None => State::Missing,
            Some(path) => self.doctor(path, &at),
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
            // The state the engineer sees is new, so the memory server's is too: what it found
            // unusable is asked again. Here, at the end, and not only when the check starts:
            // a server start that fails during the check would otherwise latch its finding
            // over the new state. After a set up, an upgrade or a join, the server is another
            // one: nothing begun before stores what it finds, and the running one stops.
            if set_up {
                inner.calls.reset();
            } else {
                inner.calls.recheck();
            }
            self.shared.work.notify_all();
        }
        // A project opened while the set up ran was not checked ([`Memory::open_project`]),
        // and the state above is the old directory's: check the one now open.
        let moved = inner
            .project
            .as_ref()
            .map_or_else(std::env::temp_dir, |project| project.root.clone())
            != dir;
        if set_up && moved && inner.job == number {
            // Fails only when the process is out of threads, as in `open_project`.
            drop(self.start(&mut inner, Job::Check));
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
                let code = code.map_or_else(|| "a signal".to_owned(), |code| format!("{code}"));
                Some(format!("{PROGRAM} doctor exited with {code}"))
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
        if let Some(endpoint) = req
            .endpoint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            args.push("--endpoint");
            args.push(endpoint);
        }
        if let Some(team) = req.team.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            args.push("--team");
            args.push(team);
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
        self.shared
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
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
        matches!(self.state_now().0, Some(State::Ready { .. }))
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

    /// [`Memory::status`]'s state, once a check under way found one: waited for up to the
    /// doctor's limit, and not at all while a set up runs, whose `quickstart` may take minutes
    /// ([`SETUP_TIMEOUT`]) and drops the check's result. `None` when it is still unknown.
    fn checked_state(&self) -> Option<State> {
        let state = self.state_now().0;
        if state.is_some() {
            return state;
        }
        let deadline = Instant::now() + self.doctor_timeout;
        let mut inner = self.lock();
        // A first check that could not start leaves the job number at 0: nothing would end the
        // wait, and the state stays unknown.
        while inner.state.is_none() && inner.job != 0 && inner.setup != Some(Setup::Running) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            inner = self
                .shared
                .changed
                .wait_timeout(inner, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        drop(inner);
        // Read again: a program removed while doctor ran is Missing now.
        self.state_now().0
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
    /// there is one, as far as it is known. Marks `path` as the file open now, so a full queue
    /// keeps its recall. Never waits for the call.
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
        self.lock().calls.open_file = Some(path.to_owned());
        self.recall(query)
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

    fn recall(&self, query: Query) -> Result<Reply<Recall>> {
        let text = query.text.clone();
        self.ask(Task::Recall(query), |calls| {
            settled(&mut calls.recalls, &mut calls.recalls_order, &text)
        })
    }

    /// Memory `id` whole, its history with it, as far as it is known.
    ///
    /// # Errors
    ///
    /// As [`Memory::recall_file`].
    pub(crate) fn detail(&self, id: MemoryId) -> Result<Reply<Detail>> {
        let key = id.clone();
        self.ask(Task::Detail(id), |calls| {
            settled(&mut calls.details, &mut calls.details_order, &key)
        })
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
            let removed = calls.remembered.remove(&key);
            if removed.is_some() {
                calls.remembered_order.retain(|k| k != &key);
            }
            removed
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
            return Ok(match answered(calls) {
                Some(Ok(found)) => Reply::Ready(found),
                Some(Err(error)) => Reply::Failed { error },
                None => calls.health.reply().unwrap_or_else(|| Reply::Failed {
                    error: LOST_ENDING.to_owned(),
                }),
            });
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
        let (reply, answer) = mpsc::sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let id;
        {
            let mut inner = self.lock();
            if let Some(why) = inner.calls.health.problem() {
                return Err(why);
            }
            // No memory thread runs to answer it.
            if inner.calls.closed {
                return Err(WINDOW_CLOSED.to_owned());
            }
            if inner.project.as_ref().is_none_or(|open| open.root != root) {
                return Err(NOT_THE_OPEN_PROJECT.to_owned());
            }
            inner.calls.reviews += 1;
            id = inner.calls.reviews;
            let task = ReviewRecall {
                id,
                queries: queries.into_iter().map(cut).collect(),
                reply,
                cancelled: Arc::clone(&cancelled),
            };
            self.queue(&mut inner, Task::Review(task))
                .map_err(|error| error_chain(&error))?;
        }
        match answer.recv_timeout(self.review_wait) {
            Ok(found) => found,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // No one will read its answer: signal cancellation so an in-flight review
                // stops before its remaining RPCs, and drop it if still queued.
                cancelled.store(true, Ordering::Relaxed);
                self.lock()
                    .calls
                    .queue
                    .retain(|task| !matches!(task, Task::Review(review) if review.id == id));
                Err(format!(
                    "{PROGRAM} was slow to answer (over {})",
                    duration_words(self.review_wait)
                ))
            }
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
            self.state_now().0
        };
        let Some(State::Ready { path }) = state else {
            return Err(format!("{PROGRAM} is not ready"));
        };
        let search_path = self.agents.wait();
        let at = Place {
            search_path: &search_path,
            dir: req.repo_dir,
        };
        let cut_query = cut(req.query.to_owned());
        if cut_query.trim().is_empty() {
            return Err("nothing to recall by".to_owned());
        }
        let k_str = req.limit.clamp(1, 10).to_string();
        let mut args: Vec<&str> = vec!["recall", "--k", &k_str];
        let safe_repo = req
            .repo_name
            .map(str::trim)
            .filter(|r| !r.is_empty() && !r.starts_with('-') && !r.chars().any(char::is_control));
        if let Some(repo) = safe_repo {
            args.push("--repo");
            args.push(repo);
        }
        // End-of-options separator so untrusted external GitHub issue/PR titles beginning with
        // `-` are never parsed as CLI flags by `hippius-mem`.
        args.push("--");
        args.push(&cut_query);
        let command = self.command(&path, &at, &args)?;
        match run(command, self.call_timeout, &self.shared.children) {
            Outcome::Exited {
                code: Some(0),
                stdout,
                ..
            } => Ok(parse_cli_recall(&stdout)),
            Outcome::Exited { code, stderr, .. } => {
                let how = code.map_or_else(|| "a signal".to_owned(), |code| format!("{code}"));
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

    /// Stops the memory thread and its server: the window closes. Does not wait for either.
    /// The tasks queued go, so a review's start thread waiting on one is answered at once.
    pub(crate) fn close(&self) {
        let mut inner = self.lock();
        inner.calls.closed = true;
        inner.calls.queue.clear();
        inner.calls.kill_server();
        self.shared.work.notify_all();
        drop(inner);
        let mut children = self
            .shared
            .children
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        children.closed = true;
        // Killed with the lock held: a command leaves the set, under it, before it is waited
        // for ([`run_with_stdin`]), so each id here is a child not yet reaped and not reused.
        for group in std::mem::take(&mut children.groups) {
            agents::kill_group(group);
        }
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
            return Ok(match answer {
                Ok(found) => Reply::Ready(found),
                Err(error) => Reply::Failed { error },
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
                Wake::Task(next) => self.run_task(&mut server, &next),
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
            if let Some(task) = calls.queue.pop_front() {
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
                    calls.insert_recall(query.text.clone(), answer);
                });
            }
            Task::Detail(id) => {
                let arguments = serde_json::json!({ "id": id.0 });
                let done = self.perform(server, next, Resend::OnExit, |server, deadline| {
                    let note = server.call_tool("get", &arguments, deadline)?;
                    let history = server.call_tool("history", &arguments, deadline)?;
                    Ok(Detail::new(note, history))
                });
                self.store(next, done, |calls, answer| {
                    calls.insert_detail(id.clone(), answer);
                });
            }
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
                let found = self.review_memories(server, next, &review.queries, &review.cancelled);
                self.lock().calls.running = None;
                self.shared.changed.notify_all();
                // Fails only when the start thread stopped waiting and dropped its end: no one
                // reads the answer then. One send on a channel of one never finds it full.
                drop(review.reply.try_send(found));
            }
        }
    }

    /// A review's memories ([`Memory::recall_review`]): a recall per query, a recall kept for
    /// the query reused, then a `get` per memory kept.
    fn review_memories(
        &self,
        server: &mut Option<Running>,
        next: &Next,
        queries: &[String],
        cancelled: &AtomicBool,
    ) -> std::result::Result<Vec<MemoryNote>, String> {
        // Run the recalls even if the caller timed out so their results stay cached for the
        // next review; only skip the uncached per-note `get` RPCs once cancelled.
        let mut recalls = Vec::with_capacity(queries.len());
        for query in queries {
            recalls.push(self.review_recall(server, next, query)?);
        }
        let mut notes = Vec::new();
        for id in strong_by_rank(&recalls) {
            if cancelled.load(Ordering::Relaxed) {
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
                .insert_recall(query.to_owned(), Ok(recall.clone()));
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
        let same_project = inner
            .project
            .as_ref()
            .is_some_and(|project| Arc::ptr_eq(&project.handle, &next.project.handle));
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
            calls.insert_remembered(job.clone(), answer);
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
    /// the start and the call: [`FIRST_CALL_TIMEOUT`] on a new server, else [`CALL_TIMEOUT`].
    fn attempt<T>(
        &self,
        server: &mut Option<Running>,
        next: &Next,
        call: &mut impl FnMut(&mut Server, Instant) -> std::result::Result<T, CallError>,
    ) -> std::result::Result<T, Failure<T>> {
        let fresh = server.is_none();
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
            CallError::Refused(message) | CallError::Unreadable(message) => {
                Failure::Done(Done::Failed(message))
            }
        };
        if server.is_none() {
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
        call(&mut running.server, deadline).map_err(|error| match error {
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
            "{PROGRAM} {how} twice within {}, and is not started again until Rescan in \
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
             again until Rescan in Settings",
            duration_words(self.first_call_timeout)
        );
        calls.health = Health::Halted(error.clone());
        calls.queue.clear();
        Some(error)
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
    /// scope when it has no `origin` remote, which names it; as [`notes::exists`] for the note.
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
    force: bool,
}

impl fmt::Debug for RememberJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RememberJob")
            .field("note", &self.note)
            .field("note_type", &self.note_type)
            .field("repo", &self.repo)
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
    Detail(MemoryId),
    Refresh,
    Remember(RememberJob),
    Review(ReviewRecall),
}

/// A review's recall ([`Memory::recall_review`]): its queries, each cut, and where its answer
/// goes. Equal only to itself, by `id`: two reviews of the same work each wait on their own
/// answer. Its `Debug` counts the queries: they quote the engineer's notes.
#[derive(Clone)]
struct ReviewRecall {
    /// [`Calls::reviews`] when it was asked.
    id: u64,
    queries: Vec<String>,
    reply: mpsc::SyncSender<std::result::Result<Vec<MemoryNote>, String>>,
    cancelled: Arc<AtomicBool>,
}

impl PartialEq for ReviewRecall {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for ReviewRecall {}

impl fmt::Debug for ReviewRecall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReviewRecall")
            .field("id", &self.id)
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
    /// The file the page shows, the one whose recall a full queue keeps.
    open_file: Option<String>,
    /// At most [`QUEUE_CAP`] tasks, each once, none of them `running`.
    queue: VecDeque<Task>,
    running: Option<Task>,
    recalls: HashMap<String, Answer<Recall>>,
    recalls_order: VecDeque<String>,
    details: HashMap<MemoryId, Answer<Detail>>,
    details_order: VecDeque<MemoryId>,
    /// The last refresh's ending and when it ended, until read, or until [`UNREAD_LIMIT`]
    /// passed.
    refreshed: Option<(Instant, Answer<Refreshed>)>,
    /// Each remember's ending and when it ended, until read once ([`Memory::remember`]), or
    /// until [`UNREAD_LIMIT`] passed.
    remembered: HashMap<RememberJob, (Instant, Answer<Remembered>)>,
    remembered_order: VecDeque<RememberJob>,
    /// Counts the reviews' recalls asked, to tell each apart ([`ReviewRecall::id`]).
    reviews: u64,
    health: Health,
    /// When the server last exited on its own (module docs).
    last_death: Option<Instant>,
    /// Servers in a row that ran out of [`FIRST_CALL_TIMEOUT`] on starting (module docs).
    cold_timeouts: u32,
    /// The running server's pid, while the memory thread has not reaped it.
    server: Option<u32>,
}

impl Calls {
    fn clear_caches(&mut self) {
        self.recalls.clear();
        self.recalls_order.clear();
        self.details.clear();
        self.details_order.clear();
    }

    fn insert_recall(&mut self, key: String, answer: Answer<Recall>) {
        insert_capped(
            &mut self.recalls,
            &mut self.recalls_order,
            ANSWERS_CAP,
            (key, answer),
        );
    }

    fn insert_detail(&mut self, key: MemoryId, answer: Answer<Detail>) {
        insert_capped(
            &mut self.details,
            &mut self.details_order,
            ANSWERS_CAP,
            (key, answer),
        );
    }

    fn insert_remembered(&mut self, key: RememberJob, answer: Answer<Remembered>) {
        insert_capped(
            &mut self.remembered,
            &mut self.remembered_order,
            REMEMBERED_CAP,
            (key, (Instant::now(), answer)),
        );
    }

    /// Forgets what made the server unusable, and the answers kept: a new check. Starts a new
    /// epoch, so nothing begun before it stores an answer or a health, and its server stops.
    fn reset(&mut self) {
        self.new_epoch();
        self.recheck();
    }

    /// Nothing begun before now stores an answer or a health, and the server stops.
    fn new_epoch(&mut self) {
        self.epoch += 1;
    }

    /// Forgets what made the server unusable, and the answers kept, leaving the server and
    /// what it is doing alone.
    fn recheck(&mut self) {
        self.health = Health::Usable;
        self.last_death = None;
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
        self.remembered_order.clear();
        self.kill_server();
    }

    /// Kills the running server's group, which the memory thread then reaps.
    fn kill_server(&self) {
        if let Some(pid) = self.server {
            agents::kill_group(pid);
        }
    }

    /// Queues `task` unless it is queued or running already. A full queue drops one first:
    /// the oldest recall for a file that is not open, else the oldest recall or read. A
    /// refresh, a remember and a review's recall are never dropped: each is a click the page,
    /// or a stage's start, waits on, and a dropped remember would lose the engineer's text.
    /// Returns false, queuing nothing, when the queue is full of those.
    fn enqueue(&mut self, task: Task) -> bool {
        if self.running.as_ref() == Some(&task) || self.queue.contains(&task) {
            return true;
        }
        if self.queue.len() == QUEUE_CAP {
            let open = self.open_file.as_deref();
            let closed_file = self.queue.iter().position(|queued| match queued {
                Task::Recall(query) => query.file.is_some() && query.file.as_deref() != open,
                Task::Detail(_) | Task::Refresh | Task::Remember(_) | Task::Review(_) => false,
            });
            let droppable = |queued: &Task| match queued {
                Task::Recall(_) | Task::Detail(_) => true,
                Task::Refresh | Task::Remember(_) | Task::Review(_) => false,
            };
            let Some(index) = closed_file.or_else(|| self.queue.iter().position(droppable)) else {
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

/// `remember`'s arguments: what the dialog showed, and no `tags`, so nothing the engineer did
/// not see is sent.
#[derive(Serialize)]
struct RememberArguments<'a> {
    note_type: NoteType,
    summary: &'a str,
    body: &'a str,
    repo: &'a str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    force: bool,
}

/// Keeps `value` under `key` in `map`, whose keys `order` lists oldest first. A new key past
/// `cap` entries drops the oldest first; a key already kept keeps its place.
fn insert_capped<K: Hash + Eq + Clone, V>(
    map: &mut HashMap<K, V>,
    order: &mut VecDeque<K>,
    cap: usize,
    (key, value): (K, V),
) {
    if !map.contains_key(&key) {
        while map.len() >= cap {
            let Some(oldest) = order.pop_front() else {
                break;
            };
            map.remove(&oldest);
        }
        order.push_back(key.clone());
    }
    map.insert(key, value);
}

/// The answer kept in `answers` under `key`: a found one stays, a failure is read once.
fn settled<K: Hash + Eq, T: Clone>(
    answers: &mut HashMap<K, Answer<T>>,
    order: &mut VecDeque<K>,
    key: &K,
) -> Option<Answer<T>> {
    if let Ok(found) = answers.get(key)? {
        Some(Ok(found.clone()))
    } else {
        order.retain(|k| k != key);
        answers.remove(key)
    }
}

/// The strong pointers of `recalls` with an id that checks, taken in turn by rank: every
/// recall's best, then every recall's second, and so on, each memory once. One query with many
/// hits then cannot push out another's best.
fn strong_by_rank(recalls: &[Recall]) -> Vec<MemoryId> {
    let lists: Vec<Vec<MemoryId>> = recalls
        .iter()
        .map(|recall| {
            recall
                .pointers
                .iter()
                .filter(|pointer| !pointer.weak)
                .filter_map(|pointer| MemoryId::parse(&pointer.id).ok())
                .collect()
        })
        .collect();
    let deepest = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut ids: Vec<MemoryId> = Vec::new();
    for rank in 0..deepest {
        for id in lists.iter().filter_map(|list| list.get(rank)) {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
    }
    ids
}

/// `text` cut at [`RECALL_TEXT_LIMIT`], on a character boundary.
fn cut(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(RECALL_TEXT_LIMIT));
    text
}

fn exited(stderr: &str) -> String {
    format!("{PROGRAM} exited{}", last_words(stderr))
}

/// `stderr`, the end of what the server printed there, after a colon; nothing when empty.
fn last_words(stderr: &str) -> String {
    if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    }
}

/// `duration` as the page says it, in whole seconds: every limit here is.
fn duration_words(duration: Duration) -> String {
    format!("{} s", duration.as_secs())
}

/// Why team memory cannot be turned on in `state`, or `None` when it is ready.
pub(crate) fn not_ready(state: Option<&State>) -> Option<String> {
    match state {
        Some(State::Ready { .. }) => None,
        None => Some(format!("{PROGRAM} is still being checked")),
        Some(State::Missing) => Some(format!("{PROGRAM} is not installed on PATH")),
        Some(State::Unconfigured { problem: None, .. }) => Some(format!(
            "{PROGRAM} is not set up (set up a trial vault in Settings first)"
        )),
        Some(State::Unconfigured {
            problem: Some(problem),
            ..
        }) => Some(problem.clone()),
    }
}

/// Where a job runs the program: the search path it was found on, which is its `PATH`, and its
/// working directory.
struct Place<'a> {
    search_path: &'a OsStr,
    dir: &'a Path,
}

/// Where the program is on `search_path`, if it is there.
fn find(search_path: &OsStr) -> Option<PathBuf> {
    agents::find_program(PROGRAM, search_path)
}

/// The engineer's configuration file (module docs, "Configuration"), from Postil's environment
/// and working directory at launch ([`user_config_from`]).
fn user_config() -> std::result::Result<PathBuf, String> {
    user_config_from(
        std::env::var_os("HIPPIUS_MEM_CONFIG"),
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
        std::env::current_dir().ok().as_deref(),
    )
}

/// The engineer's configuration file from the values of `HIPPIUS_MEM_CONFIG`,
/// `XDG_CONFIG_HOME` and `HOME`, and Postil's working directory `cwd`: `HIPPIUS_MEM_CONFIG`
/// when it names one, else the global file hippius-mem's `quickstart` writes,
/// `${XDG_CONFIG_HOME:-$HOME/.config}/hippius-mem/hippius-mem.toml`, as hippius-mem resolves
/// both (`resolve_target_path` in `hippius-mem/src/join_bundle.rs`, `global_config_path` in
/// `hippius-mem/src/setup/mcp.rs`, at db9261b); else why there is none.
///
/// Always an absolute path: hippius-mem runs in the project's root or a run's worktree, where
/// a relative one would name a file of the reviewed repository. A relative
/// `HIPPIUS_MEM_CONFIG` is taken from `cwd`, where the engineer set it; a relative
/// `XDG_CONFIG_HOME` or `HOME` is passed over, as the XDG specification says of the first and
/// `files::config_dir` does. A path that is not UTF-8 is refused: hippius-mem reads the
/// variable as UTF-8, and when it cannot, reads the working directory's `hippius-mem.toml`
/// (`from_env_and_file_with_default` in `hippius-mem/src/config.rs`).
fn user_config_from(
    config: Option<OsString>,
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
    cwd: Option<&Path>,
) -> std::result::Result<PathBuf, String> {
    let set = |value: Option<OsString>| {
        value
            .filter(|value| !value.to_string_lossy().trim().is_empty())
            .map(PathBuf::from)
    };
    let path = match set(config) {
        Some(config) if config.is_absolute() => config,
        Some(config) => cwd.map(|cwd| cwd.join(&config)).ok_or_else(|| {
            format!(
                "HIPPIUS_MEM_CONFIG is the relative path {}, and Postil's working directory is \
                 unknown: set it to an absolute path",
                config.display()
            )
        })?,
        None => set(xdg_config_home)
            .filter(|xdg| xdg.is_absolute())
            .or_else(|| {
                set(home)
                    .filter(|home| home.is_absolute())
                    .map(|home| home.join(".config"))
            })
            .ok_or_else(|| {
                "cannot tell where hippius-mem's configuration is: set HOME, or \
                 HIPPIUS_MEM_CONFIG, to an absolute path in the environment Postil starts in"
                    .to_owned()
            })?
            .join("hippius-mem/hippius-mem.toml"),
    };
    if path.to_str().is_none() {
        return Err(format!(
            "hippius-mem's configuration file {} is not UTF-8, which hippius-mem cannot read: \
             name another with HIPPIUS_MEM_CONFIG",
            path.display()
        ));
    }
    Ok(path)
}

/// hippius-mem at `path` as an agent starts it (`session/new`, spike S7): with no argument, the
/// search path as its `PATH`, no colours, and the configuration file `config` (module docs,
/// "Configuration"). The agent starts it in the session's working directory, the run's
/// worktree, whose git origin is the project's: it picks the profile doctor checked. `None`
/// when a path is not UTF-8, which ACP's strings cannot carry.
fn stdio_server(path: &Path, search_path: &OsStr, config: &Path) -> Option<McpServer> {
    let variable = |name: &str, value: &OsStr| {
        Some(EnvVariable {
            name: name.to_owned(),
            value: value.to_str()?.to_owned(),
        })
    };
    Some(McpServer {
        name: PROGRAM.to_owned(),
        command: path.to_str()?.to_owned(),
        args: Vec::new(),
        env: vec![
            variable("PATH", search_path)?,
            variable("NO_COLOR", OsStr::new("1"))?,
            variable("HIPPIUS_MEM_CONFIG", config.as_os_str())?,
        ],
    })
}

/// How a run of the program ended.
#[derive(Debug)]
enum Outcome {
    /// It closed its output and exited; `code` is `None` when a signal ended it. Each stream
    /// is its text, at most [`MAX_OUTPUT`] bytes of it, without trailing whitespace.
    Exited {
        code: Option<i32>,
        stdout: String,
        stderr: String,
    },
    /// It did not close its output within the limit, and was killed.
    TimedOut,
    NotStarted(io::Error),
}

/// Request parameters for [`Memory::recall_for_hub_repo`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct HubRecallRequest<'a> {
    pub(crate) repo_dir: &'a Path,
    pub(crate) repo_name: Option<&'a str>,
    pub(crate) query: &'a str,
    pub(crate) limit: usize,
    pub(crate) wait_for_check: bool,
}

/// A lightweight team memory hit surfaced on Hub cards and task evaluations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubMemoryHit {
    pub(crate) id: String,
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) kind: Option<String>,
}

/// Validates a CLI option value passed to `hippius-mem upgrade`: rejects leading `-` (flag
/// injection) and control/newline characters.
fn validate_cli_arg(label: &str, raw: &str, required: bool) -> Result<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        if required {
            return Err(Error::BadRequest(format!(
                "{label} is required to upgrade to remote S3"
            )));
        }
        return Ok(());
    }
    if trimmed.starts_with('-') {
        return Err(Error::BadRequest(format!(
            "{label} must not start with '-'"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Error::BadRequest(format!(
            "{label} must not contain newlines or control characters"
        )));
    }
    Ok(())
}

/// Strips TOML `#` comments outside single- and double-quoted strings.
fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_double && !in_single => return &line[..idx],
            _ => {}
        }
    }
    line
}

/// Parses non-secret storage metadata (`storage`, `bucket`, `endpoint`) from `hippius-mem.toml`,
/// ignoring unrelated TOML tables such as `[embedding]` or inactive `[profiles.*]`.
fn parse_backend_toml(text: &str, config_path: Option<String>) -> BackendInfo {
    let mut kind = BackendKind::Unknown;
    let mut bucket = None;
    let mut endpoint = None;
    let mut section = String::new();
    for raw_line in text.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line
                .trim_matches(|c| c == '[' || c == ']')
                .trim()
                .to_ascii_lowercase();
            continue;
        }
        // Only inspect top-level keys or `[storage]` / `[s3]` / `[hippius]` sections.
        if !section.is_empty() && !matches!(section.as_str(), "storage" | "s3" | "hippius") {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = value.trim().trim_matches('"').trim_matches('\'');
        if val.is_empty() {
            continue;
        }
        match key {
            "storage" | "backend" => {
                if val.eq_ignore_ascii_case("s3") || val.eq_ignore_ascii_case("hippius") {
                    kind = BackendKind::S3;
                } else if val.eq_ignore_ascii_case("local") || val.eq_ignore_ascii_case("fs") {
                    kind = BackendKind::Local;
                }
            }
            "bucket" if bucket.is_none() => bucket = Some(val.to_owned()),
            "endpoint" | "s3_endpoint" if endpoint.is_none() => endpoint = Some(val.to_owned()),
            _ => {}
        }
    }
    if kind == BackendKind::Unknown && bucket.is_some() {
        kind = BackendKind::S3;
    }
    BackendInfo {
        kind,
        bucket,
        endpoint,
        config_path,
    }
}

/// Parses memory hits from `hippius-mem recall` stdout (handles either JSON or human-readable
/// lines containing `mem_<ULID>`).
fn parse_cli_recall(stdout: &str) -> Vec<HubMemoryHit> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(stdout)
        && let Some(pointers) = value.get("pointers").and_then(serde_json::Value::as_array)
    {
        let mut hits = Vec::new();
        for p in pointers {
            if p.get("weak")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            {
                continue;
            }
            let Some(id) = p.get("id").and_then(serde_json::Value::as_str) else {
                continue;
            };
            if MemoryId::parse(id).is_err() {
                continue;
            }
            let Some(summary) = p
                .get("summary")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if hits.iter().any(|h: &HubMemoryHit| h.id == id) {
                continue;
            }
            let kind = p
                .get("type")
                .or_else(|| p.get("kind"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned);
            hits.push(HubMemoryHit {
                id: id.to_owned(),
                summary: summary.to_owned(),
                kind,
            });
        }
        return hits;
    }
    let mut hits = Vec::new();
    for line in stdout.lines() {
        let mut cursor = line.trim();
        while let Some(pos) = cursor.find("mem_") {
            let after = &cursor[pos..];
            let id: String = after
                .chars()
                .take_while(|c| *c == '_' || c.is_ascii_alphanumeric())
                .collect();
            if MemoryId::parse(&id).is_ok() {
                let rest = after[id.len()..]
                    .trim()
                    .trim_start_matches([':', '-', ']', ')', '·'])
                    .trim();
                if !rest.is_empty() && !hits.iter().any(|h: &HubMemoryHit| h.id == id) {
                    hits.push(HubMemoryHit {
                        id,
                        summary: rest.to_owned(),
                        kind: None,
                    });
                }
                break;
            }
            cursor = &after["mem_".len()..];
        }
    }
    hits
}

fn run(command: Command, timeout: Duration, children: &Mutex<Children>) -> Outcome {
    run_with_stdin(command, None, timeout, children)
}

/// Runs `command`, reading its output as it runs, for at most `timeout`. Its standard input
/// is `input`, written whole and then closed, or closed at once when there is none, so it can
/// never wait for an answer.
///
/// It runs in its own process group. Once its output is closed, or at the timeout, the group
/// is killed ([`agents::kill_group`]) before the program is reaped, so its pid, and with it
/// the group id, cannot have been reused, and nothing it left running stays. A program that
/// exited is a zombie by then, which the kill does not change, so its exit code is kept.
fn run_with_stdin(
    mut command: Command,
    input: Option<&[u8]>,
    timeout: Duration,
    children: &Mutex<Children>,
) -> Outcome {
    let spawned = command
        .process_group(0)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => return Outcome::NotStarted(error),
    };
    {
        let mut children = children.lock().unwrap_or_else(PoisonError::into_inner);
        if children.closed {
            // The window closed while this started: it ends now. Killed, it closes its output
            // at once, and reads as exited by a signal (no `code`), which no caller takes for
            // an answer.
            agents::kill_group(child.id());
        } else {
            children.groups.insert(child.id());
        }
    }
    if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
        let owned = bytes.to_vec();
        drop(
            std::thread::Builder::new()
                .name("memory-stdin".to_owned())
                .spawn(move || {
                    drop(stdin.write_all(&owned));
                }),
        );
    }

    let deadline = Instant::now() + timeout;
    let stdout = read_on_thread(child.stdout.take());
    let stderr = read_on_thread(child.stderr.take());
    let stdout = receive(&stdout, deadline);
    let stderr = stdout.as_ref().and_then(|_| receive(&stderr, deadline));
    agents::kill_group(child.id());
    // Fails when the group's kill already took it, or it had exited: both fine.
    drop(child.kill());
    // Out of the set before the wait reaps it: once reaped its id may be reused, and the
    // window's close must not signal whoever has it then ([`Memory::close`]).
    children
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .groups
        .remove(&child.id());
    let code = child.wait().ok().and_then(|status| status.code());
    match (stdout, stderr) {
        (Some(stdout), Some(stderr)) => Outcome::Exited {
            code,
            stdout,
            stderr,
        },
        _ => Outcome::TimedOut,
    }
}

/// Reads `pipe` to its end on a thread of its own, so a program that fills one stream's pipe
/// while the other is read does not block. The receiver gets the text once.
fn read_on_thread(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::sync_channel(1);
    if let Some(mut pipe) = pipe {
        let read = move || {
            let mut bytes = Vec::new();
            // A read error ends the text; what came before it is kept.
            drop((&mut pipe).take(MAX_OUTPUT).read_to_end(&mut bytes));
            // The rest is read and dropped, so the program never blocks on a full pipe.
            drop(io::copy(&mut pipe, &mut io::sink()));
            let text = String::from_utf8_lossy(&bytes).trim_end().to_owned();
            // The receiver is gone once the timeout passed; nobody wants the text then.
            drop(sender.send(text));
        };
        // A thread that cannot start drops the sender with the closure, which `receive`
        // reads as no output.
        drop(
            std::thread::Builder::new()
                .name("memory-output".to_owned())
                .spawn(read),
        );
    }
    receiver
}

/// The text from `receiver`, or `None` when it did not come by `deadline`.
fn receive(receiver: &mpsc::Receiver<String>, deadline: Instant) -> Option<String> {
    match receiver.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(text) => Some(text),
        Err(mpsc::RecvTimeoutError::Timeout) => None,
        Err(mpsc::RecvTimeoutError::Disconnected) => Some(String::new()),
    }
}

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
        let mut inner = self.lock();
        while !inner.calls.queue.is_empty() || inner.calls.running.is_some() {
            inner = self
                .shared
                .changed
                .wait(inner)
                .unwrap_or_else(PoisonError::into_inner);
        }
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
        let mut inner = self.lock();
        while inner.finished < count {
            inner = self
                .shared
                .changed
                .wait(inner)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// The state once no job runs, waiting for the latest one. Starts the first check when
    /// none ran.
    pub(crate) fn wait(&self) -> State {
        drop(self.status());
        let mut inner = self.lock();
        loop {
            if let (Some(state), false) = (&inner.state, inner.setup == Some(Setup::Running)) {
                return state.clone();
            }
            inner = self
                .shared
                .changed
                .wait(inner)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::ffi::OsStringExt;

    use super::*;

    const FILE: &str = "hippius-mem/hippius-mem.toml";

    #[test]
    fn the_engineer_s_own_value_wins_then_xdg_then_home() {
        let cwd = Some(Path::new("/launch"));
        let config = user_config_from(
            Some(OsString::from("/mine.toml")),
            Some(OsString::from("/xdg")),
            Some(OsString::from("/home")),
            cwd,
        );
        assert_eq!(config, Ok(PathBuf::from("/mine.toml")));
        let config = user_config_from(
            None,
            Some(OsString::from("/xdg")),
            Some(OsString::from("/home")),
            cwd,
        );
        assert_eq!(config, Ok(Path::new("/xdg").join(FILE)));
        // Blank counts as unset, as hippius-mem reads it.
        let config = user_config_from(
            Some(OsString::from(" ")),
            Some(OsString::from("")),
            Some(OsString::from("/home")),
            cwd,
        );
        assert_eq!(config, Ok(Path::new("/home/.config").join(FILE)));
    }

    #[test]
    fn a_relative_value_never_names_a_file_in_the_repository() {
        let cwd = Some(Path::new("/launch"));
        let config = user_config_from(
            Some(OsString::from("mine.toml")),
            None,
            Some(OsString::from("/home")),
            cwd,
        );
        assert_eq!(config, Ok(PathBuf::from("/launch/mine.toml")));
        let config = user_config_from(
            None,
            Some(OsString::from("xdg")),
            Some(OsString::from("/home")),
            cwd,
        );
        assert_eq!(config, Ok(Path::new("/home/.config").join(FILE)));
        let error = user_config_from(
            Some(OsString::from("mine.toml")),
            None,
            Some(OsString::from("/home")),
            None,
        )
        .unwrap_err();
        assert!(error.contains("set it to an absolute path"), "{error}");
        let error = user_config_from(
            None,
            Some(OsString::from("xdg")),
            Some(OsString::from("home")),
            cwd,
        )
        .unwrap_err();
        assert!(error.contains("cannot tell where"), "{error}");
    }

    #[test]
    fn no_home_and_a_path_that_is_not_utf_8_are_refused() {
        let cwd = Some(Path::new("/launch"));
        let error = user_config_from(None, None, None, cwd).unwrap_err();
        assert!(error.contains("set HOME"), "{error}");
        let latin1 = Some(OsString::from_vec(b"/caf\xe9.toml".to_vec()));
        let error = user_config_from(latin1, None, Some(OsString::from("/home")), cwd).unwrap_err();
        assert!(error.contains("is not UTF-8"), "{error}");
    }

    #[test]
    fn parse_backend_toml_respects_sections_and_quoted_hashes() {
        let toml = r#"
storage = "local"
[embedding]
endpoint = "https://embed.example.com"
[profiles.prod]
bucket = "wrong-profile-bucket"
[s3]
storage = "s3"
bucket = "team-vault#1" # trailing comment
endpoint = "https://s3.hippius.com"
"#;
        let info = parse_backend_toml(toml, None);
        assert_eq!(info.kind, BackendKind::S3);
        assert_eq!(info.bucket.as_deref(), Some("team-vault#1"));
        assert_eq!(info.endpoint.as_deref(), Some("https://s3.hippius.com"));
    }

    #[test]
    fn parse_cli_recall_validates_ids_and_scans_multiple_mem_tokens() {
        let json = r#"{"pointers":[
            {"id":"not-a-mem-id","summary":"skip me","weak":false},
            {"id":"mem_01J00000000000000000000001","summary":"Valid hit","weak":false},
            {"id":"mem_01J00000000000000000000001","summary":"Duplicate","weak":false},
            {"id":"mem_01J00000000000000000000002","summary":"   ","weak":false}
        ]}"#;
        let hits = parse_cli_recall(json);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].summary, "Valid hit");

        let text =
            "mem_pool mention before mem_01J00000000000000000000003: Always hold lock first\n";
        let text_hits = parse_cli_recall(text);
        assert_eq!(text_hits.len(), 1);
        assert_eq!(text_hits[0].id, "mem_01J00000000000000000000003");
        assert_eq!(text_hits[0].summary, "Always hold lock first");

        assert!(validate_cli_arg("bucket", "--evil", true).is_err());
        assert!(validate_cli_arg("bucket", "ok\nline2", true).is_err());
        assert!(validate_cli_arg("bucket", "my-bucket", true).is_ok());
    }

    /// One query with many hits does not push out another query's best: the review takes
    /// every query's first, then every query's second, each memory once, strong ones only.
    #[test]
    fn a_review_takes_each_query_s_best_first() {
        let recall = |pointers: &[(&str, bool)]| -> Recall {
            let pointers: Vec<_> = pointers
                .iter()
                .map(|(id, weak)| {
                    serde_json::json!({ "id": id, "summary": "s", "weak": weak,
                                        "author": "a", "updated": 1 })
                })
                .collect();
            serde_json::from_value(serde_json::json!({ "pointers": pointers })).unwrap()
        };
        let recalls = [
            recall(&[("mem_01A", false), ("mem_01B", false), ("mem_01C", false)]),
            recall(&[("mem_01W", true), ("mem_01D", false)]),
            recall(&[("mem_01E", false), ("mem_01A", false), ("not an id", false)]),
        ];
        let ids: Vec<String> = strong_by_rank(&recalls)
            .into_iter()
            .map(|id| id.0)
            .collect();
        assert_eq!(ids, ["mem_01A", "mem_01D", "mem_01E", "mem_01B", "mem_01C"]);
    }

    /// Two reviews of the same work each wait on their own answer, so each is queued; a full
    /// queue drops a page's recall to make room, never a review's.
    #[test]
    fn the_kept_save_endings_stop_at_their_cap_oldest_first() {
        let job = |n: usize| RememberJob {
            note: None,
            note_type: NoteType::Decision,
            summary: format!("s{n}"),
            body: String::new(),
            repo: "global".to_owned(),
            force: false,
        };
        let mut calls = Calls::default();
        for n in 0..=REMEMBERED_CAP {
            calls.insert_remembered(job(n), Err(String::new()));
        }
        // Kept again under the same key, an ending is not counted twice.
        calls.insert_remembered(job(REMEMBERED_CAP), Err("again".to_owned()));
        assert_eq!(calls.remembered.len(), REMEMBERED_CAP);
        assert_eq!(calls.remembered_order.len(), REMEMBERED_CAP);
        assert!(!calls.remembered.contains_key(&job(0)));
        assert!(calls.remembered.contains_key(&job(1)));
    }

    #[test]
    fn every_review_s_recall_is_queued_and_never_dropped() {
        let review = |id| {
            let (reply, _answer) = mpsc::sync_channel(1);
            Task::Review(ReviewRecall {
                id,
                queries: vec!["secret prompt".to_owned(), "a.txt".to_owned()],
                reply,
                cancelled: Arc::new(AtomicBool::new(false)),
            })
        };
        let mut calls = Calls::default();
        assert!(calls.enqueue(review(1)));
        assert!(calls.enqueue(review(2)));
        assert!(calls.enqueue(review(2)), "the same one is queued once");
        assert_eq!(calls.queue.len(), 2);

        let recall = |n: usize| {
            Task::Recall(Query {
                text: format!("q{n}"),
                file: None,
            })
        };
        for n in 2..QUEUE_CAP {
            assert!(calls.enqueue(recall(n)));
        }
        assert!(calls.enqueue(review(3)), "a recall makes room");
        let reviews = calls
            .queue
            .iter()
            .filter(|task| matches!(task, Task::Review(_)))
            .count();
        assert_eq!((calls.queue.len(), reviews), (QUEUE_CAP, 3));

        let shown = format!("{:?}", review(4));
        assert!(
            shown.contains("id: 4") && shown.contains("queries: 2"),
            "{shown}"
        );
        assert!(!shown.contains("secret"), "{shown}");
    }
}
