//! Threads: the worktree and branch each thread of runs works in (docs/design.md,
//! "Worktrees").
//!
//! A thread is a run of notes with its follow-ups and review stages. Its id is the first
//! run's (`R3`). It works in a linked git worktree of its own, on branch `postil/r3-<slug>`
//! started at the commit `HEAD` named at send, or for a lane or a plan the one its branch has on
//! the remote (`Repo::newest_base`), so two threads never write one working tree,
//! and the engineer's working tree is never an agent's.
//!
//! # The record
//!
//! `<git dir>/postil/threads.json` lists every thread with its worktree's path, its branch,
//! the commit it started from (`fork`) and the last commit Postil made or found on it
//! (`tip`), when its latest run started (`lastRun`), and whether it is open, evicted, or how
//! it ended. It is written before the worktree is made, so a crash leaves a record naming whatever
//! was made. Every change reads the file, changes one thread, and writes it whole, under an
//! exclusive lock on `threads.lock` beside it, so two windows on one repository keep each other's
//! changes. A file that cannot be read or parsed is reported and never written over.
//!
//! # Places
//!
//! Worktrees live under Postil's home folder, `~/.postil`, in
//! `worktrees/<repo>-<id>/r<n>`, `<id>` a hash of the repository's path. A repository on
//! another volume gets its worktrees under `.postil` at that volume's root instead, so the
//! build folders can be cloned (`clone.rs`), which works only within one volume. An ended
//! thread's worktree is renamed into `trash/` beside `worktrees/` and deleted there on a
//! background thread; opening the repository again finishes what a quit cut short, and frees
//! the clean worktrees in this repository's worktrees folder that no thread names ([`sweep`]).
//!
//! Each worktree is locked in git (`git worktree add --lock`) for its whole life, so neither
//! the engineer's `git worktree remove` nor a `git worktree prune` takes it. Postil frees one
//! by deleting git's record of it, lock included, so the lock never stands in its way.
//!
//! Postil deletes only what it made: a folder directly in this repository's worktrees
//! folder whose `.git` names a worktree record of this repository, and branches under
//! `postil/`. The record is a file a hand edit can change.

mod only_here;
mod scratch;
pub(crate) use only_here::only_here;

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, TryLockError};
use std::hash::{Hash, Hasher};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::clone::clone_folder;
use crate::disk;
use crate::error::{Error, Record, Result, error_chain};
use crate::files::{Versioned, other_version, parse_versioned, save_json};
use crate::repo::{Checkout, Repo};
use crate::sync::lock;
pub(crate) use scratch::Scratch;

/// The format version of `threads.json`, the one written; read too are versions 6 to 9, which
/// lack only optional fields: `lastPushedAt` (added in 7), `session` (added in 8), a pull
/// request's `isDraftAt` (added in 9) and a session's `effort` (added in 10). A record of
/// another version is refused and left as it is, never read as no threads, since the sweep
/// would then free the worktrees its threads use; an older Postil refuses a record of version
/// 10 so, by its version, where its own fields would fail it.
const THREADS_VERSION: u32 = 10;

/// The older versions read as they are: their shape is version 10's, without the optional
/// fields added since (the owner approved reading the previous version and writing the next
/// on 2026-12-19).
const THREADS_VERSIONS_READ: [u32; 4] = [6, 7, 8, 9];

/// The longest slug a branch name takes from a note, in characters. Arbitrary: long enough to
/// tell threads apart in `git branch`, short enough for a pull request's head.
const SLUG_LENGTH: usize = 40;

/// One thread, as `threads.json` stores it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Thread {
    /// The thread's first run, `R3`.
    pub(crate) id: String,
    /// The worktree's folder, absolute.
    pub(crate) path: PathBuf,
    /// The thread's branch, `postil/r3-fix-the-parser`.
    pub(crate) branch: String,
    /// The commit the branch started from: what `HEAD` named at send, or the newer commit of its
    /// upstream ([`Repo::newest_base`]).
    pub(crate) fork: String,
    /// The branch `HEAD` was on at send, or `None` when it was detached: a pull request goes
    /// to this branch.
    pub(crate) base: Option<String>,
    /// The last commit Postil made or found on the branch, before or after a run; `fork`
    /// until then. Ending the thread checks the worktree is at it, or past it.
    pub(crate) tip: String,
    /// When the thread's latest run started, in milliseconds since the Unix epoch. Eviction
    /// takes the thread whose latest run is oldest first.
    pub(crate) last_run: u64,
    pub(crate) state: State,
    /// What the worktree was not given ([`make`]), each with the reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) skipped: Vec<String>,
    /// The folders cloned into the worktree from the engineer's working tree ([`make`]), as paths
    /// from its root: only these are theirs too ([`only_here()`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) cloned: Vec<String>,
    /// The pull request opened from the thread's branch, once one is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pull_request: Option<PullRequest>,
    /// Whether its runs may change files, set before the thread is added to the record and
    /// never changed.
    pub(crate) mode: Mode,
    /// Whether this thread checks out untrusted external code (a pull request's head commit), or
    /// Autopilot launched it, on words anyone may have written and with nobody watching:
    /// persisted so follow-ups, reviews, and drafts stay sandboxed across windows and even
    /// after the originating pipeline is pruned from `pipelines.json`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) untrusted: bool,
    /// The ACP session of the agent that wrote the thread's latest work, kept so a follow-up
    /// after that agent's process ended (Postil restarted, or the window let it go) can reopen
    /// the conversation (`run/resume.rs`). `None` until such an agent, one that offers
    /// `session/resume` or `session/load`, opened a session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) session: Option<AgentSession>,
}

/// What [`make`] gave a new worktree beside the checkout, for the thread's record.
#[derive(Debug, Default)]
pub(crate) struct Given {
    /// As [`Thread::skipped`].
    pub(crate) skipped: Vec<String>,
    /// As [`Thread::cloned`].
    pub(crate) cloned: Vec<String>,
}

impl Thread {
    /// Records what a worktree made for it was given, in place of what an earlier one was.
    pub(crate) fn given(&mut self, given: Given) {
        self.skipped = given.skipped;
        self.cloned = given.cloned;
    }

    /// A thread that works, with no run yet, on `branch` at the commit `fork`.
    fn new(id: &str, path: PathBuf, branch: String, fork: &str) -> Self {
        Self {
            id: id.to_owned(),
            path,
            branch,
            fork: fork.to_owned(),
            base: None,
            tip: fork.to_owned(),
            last_run: 0,
            state: State::Open,
            skipped: Vec::new(),
            cloned: Vec::new(),
            pull_request: None,
            mode: Mode::Work,
            untrusted: false,
            session: None,
        }
    }
}

/// An agent's ACP session, as a thread keeps it for a later follow-up to reopen, with what it
/// was opened under: it is reopened only by the same agent, command and model, in the same
/// worktree, with team memory and the sandbox as they were (`run/resume.rs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AgentSession {
    /// The agent's session id.
    pub(crate) id: String,
    /// The latest run sent to the session: a follow-up of that run reopens it.
    pub(crate) run: String,
    /// The agent's name in the settings.
    pub(crate) agent: String,
    /// The command that started it.
    pub(crate) command: String,
    /// The model the session was set to, `None` for the agent's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    /// The effort level the session ran at, as the agent reported it, for its reopening to go
    /// on at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) effort: Option<String>,
    /// The session's working directory, the thread's worktree.
    pub(crate) cwd: PathBuf,
    /// Whether the session was asked with hippius-mem's MCP server: an agent may have
    /// refused it.
    pub(crate) mcp: bool,
    /// Whether the agent ran in the sandbox of an untrusted checkout.
    pub(crate) sandboxed: bool,
}

/// Whether a thread's runs may change files (docs/review-assist.md, "Where read-only agents
/// run").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum Mode {
    /// Its runs work on notes: they edit, and their changes are applied or opened as a pull
    /// request.
    Work,
    /// Its runs only read, as an ask's do: every tool call but a read is refused, edits made
    /// without asking are undone, and there is nothing to apply, review or open as a pull
    /// request.
    Read,
}

/// A thread's pull request on GitHub, as Postil last read it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PullRequest {
    pub(crate) url: String,
    pub(crate) state: PullState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) is_draft: Option<bool>,
    /// When `is_draft` was learned, in seconds since the epoch: a read of GitHub started
    /// before then says nothing of it ([`follow_drafts`]). `None` in a record from before it
    /// was kept, and for what the Hub held as a pipeline started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) is_draft_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_pushed: Option<String>,
    /// When `last_pushed` was recorded, in seconds since the epoch: what GitHub said of the
    /// pull request's head before then says nothing of it (see [`unpushed`]). `None` in a
    /// record from before it was kept.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_pushed_at: Option<u64>,
    /// Remote head branch name when attached to an existing GitHub PR (e.g. `feat/my-pr`),
    /// so pushes target `refs/heads/<local>:refs/heads/<target_ref>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) target_ref: Option<String>,
}

/// Where the commits of a thread stand against its pull request on GitHub ([`unpushed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unpushed {
    /// None that GitHub lacks: none were made since the last push, or they were pushed from
    /// elsewhere, and the pull request's head is the thread's tip.
    Nothing,
    /// Commits to push onto the head last pushed.
    ToPush,
    /// Commits made on a head the pull request moved on from since: their push, leased on
    /// the commit last pushed, is refused. Out of date, not to push.
    OutOfDate,
}

/// Where a thread at `tip` stands against its pull request `pr`, of which `head` is GitHub's
/// head as the Hub holds it, read no earlier than `head_as_of` (seconds since the epoch;
/// `None` while that is not known, or Postil just changed the pull request). The head is
/// believed to have moved on only when it was read after `last_pushed` was recorded: a
/// pipeline records the head `gh` gives as it starts, which the Hub may not have seen yet.
/// The page reads its threads the same way (`unpushedState`, ui/hub.js).
pub(crate) fn unpushed(
    pr: &PullRequest,
    tip: &str,
    head: Option<&str>,
    head_as_of: Option<u64>,
) -> Unpushed {
    let Some(pushed) = pr.last_pushed.as_deref() else {
        return Unpushed::Nothing;
    };

    if tip.is_empty() || tip == pushed || head == Some(tip) {
        return Unpushed::Nothing;
    }

    let read_since = head_as_of.is_some_and(|read| read >= pr.last_pushed_at.unwrap_or(0));

    if read_since && head.is_some_and(|head| head != pushed) {
        Unpushed::OutOfDate
    } else {
        Unpushed::ToPush
    }
}

/// Whether a pull request is open, or how it closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PullState {
    Open,
    Merged,
    Closed,
}

/// Whether a thread is open, or how it ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum State {
    /// Its worktree is on disk (or being made), and its runs can go on.
    Open,
    /// Its worktree was freed to keep the disk in bounds; its branch and record stay, and its
    /// next run makes the worktree again from the branch.
    Evicted,
    /// Its changes were written into the engineer's working tree; the worktree is gone.
    Applied,
    /// It ended with nothing applied; the worktree is gone.
    Discarded,
}

impl State {
    /// Whether the thread is over, applied or discarded: no run goes on in it.
    pub(crate) fn ended(&self) -> bool {
        matches!(self, Self::Applied | Self::Discarded)
    }
}

/// `threads.json`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Threads {
    version: u32,
    threads: Vec<Thread>,
}

/// A new thread for run `id` of `repo`, its first note's text `title`: its place, its branch
/// and the commit it starts from, `fork`. It works ([`Mode::Work`]) until the caller sets
/// another mode, before the thread is added. Nothing is written or made.
///
/// # Errors
///
/// [`Error::NoHome`] when `home` is `None`; [`Error::ColonInPath`] when the worktree's
/// path would hold a colon; and the git error when the branch `HEAD` is on cannot be read.
pub(crate) fn plan(
    repo: &Repo,
    home: Option<&Path>,
    id: &str,
    fork: &str,
    title: &str,
) -> Result<Thread> {
    // Resolved, as git resolves the repository's root: an agent reports paths as the system
    // gives them (`/private/tmp` for `/tmp` on macOS), and Postil strips the worktree's path
    // from them.
    let home = resolved(home.ok_or(Error::NoHome)?);
    let folder = id.to_lowercase();
    let path = worktrees_dir(repo.root(), &home).join(&folder);
    // git cannot be kept from searching up out of a folder under one with a colon in its
    // path (`repo::run_git_with`). `repo_name` turns the colons of the repository's name into
    // dashes, so only Postil's home, or a volume's name, can hold one.
    if path.as_os_str().as_bytes().contains(&b':') {
        return Err(Error::ColonInPath { path });
    }

    let base = Some(repo.branch()?).filter(|branch| !branch.is_empty());
    let branch = free_branch(repo, &branch_name(&folder, title))?;

    Ok(Thread {
        base,
        last_run: now(),
        ..Thread::new(id, path, branch, fork)
    })
}

/// Makes `thread`'s worktree, locked in git, on its branch: a new branch at the fork commit for an
/// open thread, its existing branch for an evicted one. Then checks out its submodules, and, for a
/// thread that works, clones the engineer's ignored folders (`target`, `node_modules`,
/// `tests/e2e/node_modules`) into it: a thread that only reads builds nothing. Returns what was
/// cloned, and what was not given to the worktree, each with the reason: a folder that could not
/// be cloned or copied, a Python virtual environment (it names its own absolute path, so a clone
/// would install into the engineer's), or submodules that could not be checked out. Takes as long
/// as a checkout, plus seconds per large folder; checking out submodules may fetch over the
/// network ([`Repo::update_submodules`]).
///
/// # Errors
///
/// [`Error::WriteWorktree`] when the folder above the worktree cannot be made, and the git
/// error when the worktree cannot be added.
pub(crate) fn make(repo: &Repo, thread: &Thread) -> Result<Given> {
    let parent = thread
        .path
        .parent()
        .expect("a worktree's path is <home>/worktrees/<repo>/<folder>");
    fs::create_dir_all(parent).map_err(cannot_write(parent))?;

    // git's record of a worktree here whose folder is gone (a free cut short between moving
    // the folder and dropping the record) would make git refuse the add: dropped, as `free`
    // would have.
    if thread.path.symlink_metadata().is_err()
        && let Ok(Some(record)) = repo.worktree_record(&thread.path)
    {
        fs::remove_dir_all(&record).map_err(cannot_write(&record))?;
    }

    let checkout = match thread.state {
        State::Evicted => Checkout::Existing {
            branch: &thread.branch,
        },
        State::Open | State::Applied | State::Discarded => Checkout::New {
            branch: &thread.branch,
            fork: &thread.fork,
        },
    };
    let add_result = if thread.untrusted {
        repo.add_worktree_untrusted(&thread.path, checkout)
    } else {
        repo.add_worktree(&thread.path, checkout)
    };
    if let Err(error) = add_result {
        // git keeps the branch `worktree add -b` made when its checkout then fails (a filter
        // that fails, a full disk): deleted, as no record names it any more. Not one another
        // working tree made meanwhile, which git refused to make again, nor one that moved.
        if let Checkout::New { branch, fork } = checkout
            && !matches!(&error, Error::Git { stderr, .. } if stderr.contains("already exists"))
        {
            drop(repo.delete_branch_at(branch, fork));
        }

        return Err(error);
    }

    // The worktree is made from here on: what fails now is something it was not given, not a
    // failed make, which would drop the thread and leave the worktree with no owner.
    let tree = match Repo::open(&thread.path) {
        Ok(tree) => tree,
        Err(error) => {
            let why = error_chain(&error);

            return Ok(Given {
                skipped: vec![format!("submodules and ignored folders: {why}")],
                cloned: Vec::new(),
            });
        }
    };

    let mut skipped = Vec::new();
    let mut cloned = Vec::new();
    if thread.untrusted {
        // Untrusted checkouts must never run unsandboxed `git submodule update --init`:
        // `.gitmodules` in a fork PR would otherwise write URLs into `<common>/config` and
        // fetch from attacker hosts outside Seatbelt before the agent even starts.
        if tree.root().join(".gitmodules").exists() {
            skipped.push("submodules: skipped, as its agents run in a sandbox".to_owned());
        }
    } else if let Err(error) = tree.update_submodules() {
        skipped.push(format!("submodules: {}", error_chain(&error)));
    }

    if thread.mode == Mode::Read {
        return Ok(Given { skipped, cloned });
    }

    let folders = repo.ignored_folders().unwrap_or_else(|error| {
        skipped.push(format!("ignored folders: {}", error_chain(&error)));
        Vec::new()
    });

    let mut wanted = Vec::new();
    for name in folders {
        let to = thread.path.join(&name);
        if repo.root().join(&name).join("pyvenv.cfg").exists() {
            skipped.push(format!("{name}: a Python virtual environment"));
        } else if to.symlink_metadata().is_err() && inside(&thread.path, &to) {
            // Left out without a word: a folder a checkout or a submodule made, which is the
            // worktree's own; one in a folder the checkout did not make, as that holds no
            // tracked file (there is no place for it, and a build there would make its own);
            // and one below a symlink the checkout made, whose clone would land outside.
            wanted.push(format!("{name}/"));
        }
    }

    // One `git check-ignore` for them all, not one per folder.
    let ignored = tree.ignored_among(&wanted);
    for folder in wanted {
        let name = folder.trim_end_matches('/');
        let (from, to) = (repo.root().join(name), thread.path.join(name));
        if !ignored.contains(&folder) {
            // Ignored by a rule the engineer has not committed: the worktree's commit
            // would take the whole folder in.
            skipped.push(format!("{name}: not ignored by the committed .gitignore"));
        } else if let Err(error) = clone_or_copy(&from, &to) {
            skipped.push(format!("{name}: {error}"));
        } else {
            cloned.push(name.to_owned());
        }
    }

    Ok(Given { skipped, cloned })
}

/// The [`Error::WriteWorktree`] of a failed change to `path`.
fn cannot_write(path: &Path) -> impl FnOnce(io::Error) -> Error {
    |source| Error::WriteWorktree {
        path: path.to_owned(),
        source,
    }
}

/// Whether the folder `path` would be made in is a folder of the worktree at `root`, with no
/// symlink on the way out of it: its parent exists and resolves to a folder under `root`.
fn inside(root: &Path, path: &Path) -> bool {
    let (Some(parent), Ok(root)) = (path.parent(), root.canonicalize()) else {
        return false;
    };
    parent
        .canonicalize()
        .is_ok_and(|parent| parent.is_dir() && parent.starts_with(root))
}

/// Clones the folder `from` to `to` in one call. A volume that cannot clone at all (another
/// volume, HFS+, exFAT, a network share that says so) is refused: a full copy of a build
/// folder on every send costs the disk this is meant to save. When the clone fails for another
/// reason, copies it with `cp -c -R`, which clones file by file and copies in full only a file
/// it cannot clone. A share that reports a missing clone feature with another error is copied
/// in full.
fn clone_or_copy(from: &Path, to: &Path) -> io::Result<()> {
    match clone_folder(from, to) {
        Ok(()) => return Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::Unsupported | io::ErrorKind::CrossesDevices
            ) =>
        {
            return Err(io::Error::new(
                error.kind(),
                "this volume cannot clone it, and a full copy would cost its size",
            ));
        }
        Err(_) => {}
    }

    // A failed clone can leave a part behind; `cp` would copy into it.
    drop(fs::remove_dir_all(to));

    let copied = Command::new("cp")
        .arg("-c")
        .arg("-R")
        .arg(from)
        .arg(to)
        .output()?;
    if copied.status.success() {
        return Ok(());
    }

    drop(fs::remove_dir_all(to));

    Err(io::Error::other(cp_failure(&copied)))
}

/// What a failed `cp` said, or how it ended when it said nothing (a signal, say).
fn cp_failure(output: &std::process::Output) -> String {
    let said = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if said.is_empty() {
        format!("cp {}", output.status)
    } else {
        said
    }
}

/// Every thread of `repo`, in the order they were added.
///
/// # Errors
///
/// [`Error::ReadThreads`] when the record cannot be read or parsed.
pub(crate) fn all(repo: &Repo) -> Result<Vec<Thread>> {
    Ok(read(&threads_file(repo))?.threads)
}

/// The thread of `repo` that opened pull request `number` (at `url`, when given: a fork's pull
/// request and the repository's own can share a number), its latest when several did. A thread
/// that pushes to a pull request opened elsewhere names its head branch (`target_ref`) and did
/// not open it. `None` for a pull request Postil did not open here, and when the record cannot
/// be read.
pub(crate) fn that_opened(repo: &Repo, number: u64, url: &str) -> Option<Thread> {
    let asked = address(url);
    all(repo)
        .ok()?
        .into_iter()
        .filter(|thread| {
            thread.mode == Mode::Work
                && thread.pull_request.as_ref().is_some_and(|pull| {
                    pull.target_ref.is_none()
                        && crate::github::pr_number_from_url(&pull.url) == Some(number)
                        && (asked.is_empty() || address(&pull.url) == asked)
                })
        })
        .max_by_key(|thread| thread.last_run)
}

/// A pull request's URL as two records of it compare: GitHub's addresses differ in case and in a
/// trailing slash only.
fn address(url: &str) -> String {
    url.trim().trim_end_matches('/').to_ascii_lowercase()
}

/// Records in the threads of `repo` whether each open pull request of `drafts`, by URL, is a
/// draft: one marked ready, or back to draft, on GitHub, or from the Hub, is so in the thread
/// too, whose actions follow it. `read_at` is when the read of GitHub that found them started
/// (seconds since the epoch): a thread whose draft state was learned since then
/// (`is_draft_at`, a Ready recorded while that read ran) keeps it. `None` for a change Postil
/// just made on GitHub, which every thread takes, stamped now. A pull request merged or closed
/// is left to its thread's own read (`api/thread/pr/state`). Writes nothing when every thread
/// holds it already. Returns the ids of the threads changed.
///
/// # Errors
///
/// As [`update`].
pub(crate) fn follow_drafts(
    repo: &Repo,
    drafts: &[(&str, bool)],
    read_at: Option<u64>,
) -> Result<Vec<String>> {
    let drafts: Vec<(String, bool)> = drafts
        .iter()
        .map(|&(url, draft)| (address(url), draft))
        .collect();
    let behind = |thread: &Thread| {
        let pull = thread.pull_request.as_ref()?;
        if pull.state != PullState::Open {
            return None;
        }

        let at = address(&pull.url);
        let &(_, draft) = drafts.iter().find(|(url, _)| *url == at)?;
        let newer =
            read_at.is_none_or(|read| pull.is_draft_at.is_none_or(|learned| read > learned));

        (newer && pull.is_draft != Some(draft)).then_some(draft)
    };
    if !all(repo)?.iter().any(|thread| behind(thread).is_some()) {
        return Ok(Vec::new());
    }

    let stamp = read_at.unwrap_or_else(crate::usage::now_secs);
    let mut changed = Vec::new();
    change(repo, |threads| {
        for thread in threads.iter_mut() {
            if let Some(draft) = behind(thread)
                && let Some(pull) = &mut thread.pull_request
            {
                pull.is_draft = Some(draft);
                pull.is_draft_at = Some(stamp);
                changed.push(thread.id.clone());
            }
        }
        Ok(())
    })?;

    Ok(changed)
}

/// The thread `id` of `repo`, or `None` when the record has none (a thread forgotten).
///
/// # Errors
///
/// As [`all`].
pub(crate) fn find(repo: &Repo, id: &str) -> Result<Option<Thread>> {
    Ok(all(repo)?.into_iter().find(|t| t.id == id))
}

/// Adds the new `thread` to the record.
///
/// # Errors
///
/// [`Error::ReadThreads`] when the record cannot be read or parsed, or has a thread of that
/// id already (a crash can give a deleted run's number again, and two entries of one id
/// would be removed together); [`Error::WriteThreads`] when it cannot be locked or written.
pub(crate) fn add(repo: &Repo, thread: &Thread) -> Result<()> {
    change(repo, |threads| {
        if threads.iter().any(|t| t.id == thread.id) {
            return Err(Error::ReadThreads {
                path: threads_file(repo),
                problem: format!(
                    "it has a thread {} already (remove that entry: its run log is gone)",
                    thread.id
                ),
            });
        }
        threads.push(thread.clone());
        Ok(())
    })
}

/// Changes the stored thread `id` with `edit`, under the record's lock, so a change made
/// meanwhile by another call or window to another field is kept. A thread the record no
/// longer has is left so.
///
/// # Errors
///
/// As [`add`].
pub(crate) fn update(repo: &Repo, id: &str, edit: impl FnOnce(&mut Thread)) -> Result<()> {
    change(repo, |threads| {
        if let Some(stored) = threads.iter_mut().find(|t| t.id == id) {
            edit(stored);
        }
        Ok(())
    })
}

/// Records the threads whose ids are in `ids` as untrusted: one made before the record
/// said so would have Postil's git work in its worktree with no fence ([`open`]). Writes nothing
/// when each says so already.
///
/// # Errors
///
/// As [`add`].
pub(crate) fn mark_untrusted(repo: &Repo, ids: &HashSet<&str>) -> Result<()> {
    let unmarked = |thread: &Thread| !thread.untrusted && ids.contains(thread.id.as_str());
    if ids.is_empty() || !all(repo)?.iter().any(unmarked) {
        return Ok(());
    }

    change(repo, |threads| {
        for thread in threads.iter_mut().filter(|thread| unmarked(thread)) {
            thread.untrusted = true;
        }

        Ok(())
    })
}

/// Removes the threads whose ids are in `ids` from the record. Writes nothing when `ids` is
/// empty.
///
/// # Errors
///
/// As [`add`].
pub(crate) fn remove(repo: &Repo, ids: &[String]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    change(repo, |threads| {
        threads.retain(|t| !ids.contains(&t.id));
        Ok(())
    })
}

/// A folder moved into the trash, on disk until it is deleted. Moving is a rename, instant on
/// one volume; deleting takes seconds for a build folder, so the caller chooses when, once it
/// holds no lock another window waits on.
#[derive(Debug)]
#[must_use = "delete it now or later; a folder left in the trash goes when the project opens"]
pub(crate) struct Trashed(PathBuf);

impl Trashed {
    /// Deletes the folder before returning, so the space it frees can be measured: eviction,
    /// on a run's start thread, where no request waits. Errors are ignored: what is left goes
    /// with the next delete of the trash.
    pub(crate) fn delete_now(self) {
        remove_tree_best_effort(&self.0);
    }

    /// Deletes everything in the trash on a background thread ([`empty_trash`]): an ending or
    /// a forgotten thread answers the page at once.
    pub(crate) fn delete_later(self) {
        if let Some(trash) = self.0.parent() {
            empty_trash(trash);
        }
    }
}

/// Moves the folder at `path` into `repo`'s trash under Postil's home `home`, named from
/// `name` and a count unique to this process.
fn move_to_trash(repo: &Repo, home: &Path, path: &Path, name: &str) -> io::Result<Trashed> {
    // A unique name in the trash only: nothing is ordered by it.
    static TRASHED: AtomicU64 = AtomicU64::new(0);

    let trash = trash_for(repo.root(), home);

    // The time too: a process that reuses a crashed one's id would otherwise meet the folder
    // that one left half deleted under the same name.
    let started = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());

    // A folder below the top (`tests/e2e/node_modules`) goes to the top of the trash.
    let name = name.replace('/', "-");
    let to = trash.join(format!(
        "{name}-{}-{started}-{}",
        std::process::id(),
        TRASHED.fetch_add(1, Ordering::Relaxed)
    ));

    fs::create_dir_all(&trash)?;
    fs::rename(path, &to)?;

    Ok(Trashed(to))
}

/// Refuses to free `thread`'s worktree while it holds what is nowhere else ([`only_here()`]):
/// asked first wherever Postil would free one of itself.
///
/// # Errors
///
/// [`Error::ThreadChanged`] naming it, and as [`only_here()`].
pub(crate) fn refuse_only_here(repo: &Repo, home: &Path, thread: &Thread) -> Result<()> {
    let found = only_here(repo, home, thread)?;
    if found.is_empty() {
        return Ok(());
    }

    Err(holds_only_here(thread, &found))
}

/// The refusal to free `thread`'s worktree, which holds `found` and nowhere else does, a few of
/// them by name.
pub(crate) fn holds_only_here(thread: &Thread, found: &[String]) -> Error {
    /// How many of what is there are named.
    const NAMED: usize = 5;

    let named = found[..found.len().min(NAMED)].join(", ");
    let more = match found.len().saturating_sub(NAMED) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };

    Error::ThreadChanged {
        path: thread.path.clone(),
        found: format!("{named}{more}"),
        only_here: true,
    }
}

/// Frees `thread`'s worktree: renames its folder into the trash beside the worktrees, drops
/// git's record of that one worktree, and returns the folder in the trash for the caller to
/// delete. A worktree that is not on disk (never made, freed before, or deleted by hand) only
/// has git's record dropped, if git has one, and gives `None`. Does not touch the branch or
/// the thread's record.
///
/// The path comes from `threads.json`, which a hand edit can point anywhere, so a folder is
/// freed only when it is directly in this repository's worktrees folder under Postil's home
/// `home` ([`check_place`]), and the trash is found from that folder, never from the path.
/// And only when it holds nothing freeing would lose ([`check`]), so no caller can forget to
/// ask.
///
/// # Errors
///
/// [`Error::NotAWorktree`] for a folder anywhere else, or whose `.git` names no worktree
/// record of this repository; [`Error::ThreadChanged`] as [`check`]; [`Error::WriteWorktree`]
/// when the folder cannot be moved into the trash or git's record removed; and the git
/// errors.
pub(crate) fn free(repo: &Repo, home: &Path, thread: &Thread) -> Result<Option<Trashed>> {
    check_place(repo, home, thread)?;
    check(repo, home, thread)?;
    free_checked(repo, home, thread)
}

/// Frees `thread`'s worktree after the caller has already verified it with [`check_place`] and
/// [`check`] under the same thread lock, avoiding redundant git spawns.
pub(crate) fn free_checked(repo: &Repo, home: &Path, thread: &Thread) -> Result<Option<Trashed>> {
    let record = repo.worktree_record(&thread.path)?;
    let mut trashed = None;
    if thread.path.symlink_metadata().is_ok() {
        let path = fs::canonicalize(&thread.path).unwrap_or_else(|_| thread.path.clone());
        // From the folder's own name, which `check_place` checked, never from the record's
        // id: a hand-edited id could name a place outside the trash.
        let folder = path
            .file_name()
            .expect("check_place passed, so the path ends in a folder's name")
            .to_string_lossy()
            .into_owned();
        let moved = move_to_trash(repo, home, &path, &folder);
        trashed = Some(moved.map_err(cannot_write(&path))?);
    }

    if let Some(record) = record {
        fs::remove_dir_all(&record).map_err(cannot_write(&record))?;
    }

    Ok(trashed)
}

/// Frees `thread`'s worktree ([`free`], with its checks) and deletes its branch while that
/// still names the thread's tip and no working tree has it checked out
/// ([`Repo::delete_branch_at`]): what goes with a thread's last note. A branch past the tip
/// stays, as the engineer's work, and only a branch under `postil/` is deleted at all, since
/// the name comes from the record, which a hand edit can change. Does not touch the record.
///
/// # Errors
///
/// As [`free`] and [`Repo::delete_branch_at`].
pub(crate) fn forget(repo: &Repo, home: &Path, thread: &Thread) -> Result<()> {
    check_place(repo, home, thread)?;
    check(repo, home, thread)?;

    forget_checked(repo, home, thread)
}

/// [`forget`], after the caller has already verified `thread`'s worktree, as for
/// [`free_checked`].
///
/// # Errors
///
/// As [`free_checked`] and [`Repo::delete_branch_at`].
pub(crate) fn forget_checked(repo: &Repo, home: &Path, thread: &Thread) -> Result<()> {
    if let Some(trashed) = free_checked(repo, home, thread)? {
        trashed.delete_later();
    }

    if thread.branch.starts_with("postil/") {
        repo.delete_branch_at(&thread.branch, &thread.tip)?;
    }

    Ok(())
}

/// Moves the ignored folders of `thread`'s worktree (the cloned `target` and `node_modules`,
/// and whatever the agent's builds made) into the trash, and returns them for
/// the caller to delete: build output a build makes again, and most of a worktree's size. One that
/// may be more than that ([`only_here()`]) stays. A symlink is not followed, and a folder that
/// cannot be moved is left where it is. Opens the worktree only through [`open`]. The thread's
/// record no longer calls them cloned: one of the same name there later is its agent's.
///
/// # Errors
///
/// As [`open`] and [`update`], nothing then moved, and the git error when the ignored folders
/// cannot be listed.
pub(crate) fn trash_build_folders(
    repo: &Repo,
    home: &Path,
    thread: &Thread,
) -> Result<Vec<Trashed>> {
    let tree = open(repo, home, thread)?;
    let mut folders = tree.ignored_folders()?;
    let mut kept: Vec<String> = folders.iter().map(|name| format!("{name}/")).collect();
    kept.retain(|entry| !only_here::made_again(entry));
    only_here::drop_held(repo, thread, &mut kept);
    folders.retain(|name| !kept.contains(&format!("{name}/")));
    if thread.cloned.iter().any(|name| folders.contains(name)) {
        update(repo, &thread.id, |stored| {
            stored.cloned.retain(|name| !folders.contains(name));
        })?;
    }

    Ok(folders
        .into_iter()
        .filter_map(|name| move_to_trash(repo, home, &thread.path.join(&name), &name).ok())
        .collect())
}

/// The free space, in bytes, on the volume that holds the worktrees of `repo`
/// ([`disk::available`]), or `None` when it cannot be measured.
pub(crate) fn available_space(repo: &Repo, home: &Path) -> Option<u64> {
    let base = base_for(repo.root(), &resolved(home));
    // Postil's folders may not be made yet; the volume is the same.
    let existing = base.ancestors().find(|ancestor| ancestor.exists())?;
    disk::available(existing).ok()
}

/// Frees each folder in this repository's worktrees folder that no thread of the record names,
/// when it is a worktree of this repository that [`free`] would free: no work Postil did not
/// commit, on a branch under `postil/`. Also each copy a check was run in that no process uses
/// ([`Scratch`]). A thread taken out of the record by hand leaves one,
/// and nothing else would ever free it. Any other folder is left as it is. Deletes on a
/// background thread.
///
/// The folders are listed before the record is read: a thread is written to the record before
/// its worktree is made, so a listed folder whose thread is live is named in the record read
/// after.
///
/// # Errors
///
/// As [`all`]. A folder that cannot be freed is not an error: it is kept.
pub(crate) fn sweep(repo: &Repo, home: &Path) -> Result<()> {
    let home = resolved(home);

    // Every `<repo>-<id>` folder, not only this build's: the id hashes the repository's path
    // with Rust's `DefaultHasher`, which a toolchain update may change, and the folders made
    // before would never be swept. Another repository of the same name has a folder there
    // too; its worktrees name no record of this one, and are skipped below.
    let name = repo_name(repo.root());
    let Ok(groups) = fs::read_dir(base_for(repo.root(), &home).join("worktrees")) else {
        return Ok(());
    };

    let folders: Vec<PathBuf> = groups
        .flatten()
        .filter(|group| is_repo_folder(&name, &group.file_name()))
        .filter_map(|group| fs::read_dir(group.path()).ok())
        .flat_map(|entries| entries.flatten().map(|entry| entry.path()))
        .collect();

    let named: HashSet<PathBuf> = in_every_working_tree(repo)?
        .iter()
        .map(|t| resolved(&t.path))
        .collect();
    for path in folders {
        if named.contains(&resolved(&path)) {
            continue;
        }

        // A folder whose `.git` names no record of this repository is not known to be
        // Postil's; checked before `Repo::open`, which would search up out of it.
        if !matches!(repo.worktree_record(&path), Ok(Some(_))) {
            continue;
        }

        match scratch::find(repo, &path) {
            scratch::Found::Worktree => {}
            scratch::Found::InUse => continue,
            scratch::Found::Left(held) => {
                let copy = Thread::new("", path, String::new(), "");
                if let Ok(Some(trashed)) = free_checked(repo, &home, &copy) {
                    trashed.delete_later();
                    held.let_go();
                }

                continue;
            }
        }

        let Ok(tree) = Repo::open(&path) else {
            continue;
        };

        let (Ok(branch), Ok(Some(head))) = (tree.branch(), tree.head()) else {
            continue;
        };

        // A thread with no record, at the commit it is at: `free` checks it as any other.
        // Whose it was is not known, so it is not trusted.
        let mut orphan = Thread::new("", path, branch, &head);
        orphan.untrusted = true;
        // Nor what it started from: no submodule's commit counts as GitHub's.
        orphan.fork.clear();
        if refuse_only_here(repo, &home, &orphan).is_ok()
            && let Ok(Some(trashed)) = free(repo, &home, &orphan)
        {
            trashed.delete_later();
        }
    }

    Ok(())
}

/// The threads every working tree of `repo`'s repository records: its main one's and each
/// linked worktree's (`<common git dir>/worktrees/<name>/postil`). Each keeps its own record,
/// but git's worktree records are shared, so a thread of another window open on a linked
/// worktree of the repository passes [`Repo::worktree_record`] here, and must count as named.
///
/// # Errors
///
/// As [`all`], for any working tree's record: one that cannot be read leaves its threads
/// unknown, and none is swept.
fn in_every_working_tree(repo: &Repo) -> Result<Vec<Thread>> {
    let mut threads = all(repo)?;
    let common = repo.common_dir()?;
    let linked = fs::read_dir(common.join("worktrees"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path());
    for git_dir in std::iter::once(common.to_owned()).chain(linked) {
        threads.extend(read(&git_dir.join("postil").join("threads.json"))?.threads);
    }

    Ok(threads)
}

/// Milliseconds since the Unix epoch, for [`Thread::last_run`]: seconds would make two runs
/// started in one second equally old. 0 on a clock set before the epoch.
pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).expect("u64 milliseconds last 584 million years")
        })
}

/// `thread`'s worktree, opened only when it is Postil's: where Postil puts worktrees
/// ([`check_place`]), with a `.git` that names a worktree record of `repo` which names it back
/// ([`Repo::worktree_record`]), and a branch under `postil/`. Every git call in a thread's
/// worktree after [`make`] goes through this (`make` opens the worktree git has only just
/// written, before any agent): the worktree is put back on the recorded branch by force
/// (undoing a reviewer's edits), which must never be the engineer's branch, and a folder
/// whose `.git` was deleted after this check (an agent may delete it) fails git's calls
/// instead of reaching a repository above it (`Repo`'s calls search only their own folder).
///
/// The agent of an untrusted thread may write the worktree's git files, so Postil's git runs
/// there inside a fence of its own ([`Repo::fence_in`]). It would fail on files that lead out of
/// it, so those are looked for first ([`Repo::file_git_did_not_write`]), to say what is wrong.
///
/// # Errors
///
/// [`Error::WorktreeGitFiles`] for an untrusted thread's when they are not;
/// [`Error::NotAWorktree`] for a folder that is not Postil's, or not a worktree of `repo`;
/// [`Error::ReadThreads`] for a branch outside `postil/`; and as [`Repo::open`].
pub(crate) fn open(repo: &Repo, home: &Path, thread: &Thread) -> Result<Repo> {
    if !thread.branch.starts_with("postil/") {
        return Err(Error::ReadThreads {
            path: threads_file(repo),
            problem: format!(
                "thread {} names branch {}, which is not under postil/",
                thread.id, thread.branch
            ),
        });
    }

    check_place(repo, home, thread)?;

    let not_ours = || Error::NotAWorktree {
        path: thread.path.clone(),
    };
    repo.worktree_record(&thread.path)?.ok_or_else(not_ours)?;

    let mut tree = Repo::open(&thread.path)?;
    // `Repo::open` searches up from the folder, so a `.git` deleted since the check above
    // would open the repository that holds it.
    match (tree.root().canonicalize(), thread.path.canonicalize()) {
        (Ok(root), Ok(path)) if root == path => {}
        _ => return Err(not_ours()),
    }

    if thread.untrusted
        && let Some(file) = tree.file_git_did_not_write(&thread.branch)?
    {
        return Err(Error::WorktreeGitFiles {
            path: thread.path.clone(),
            problem: format!("{} is not as git leaves it", file.display()),
        });
    }
    if thread.untrusted {
        tree.fence_in(&thread.branch)?;
    }

    Ok(tree)
}

/// Checks that a commit in `tree`, `thread`'s worktree as [`open`] gave it, would move no branch
/// but the thread's, for an untrusted thread. One with `HEAD` detached moves none.
///
/// # Errors
///
/// [`Error::WorktreeGitFiles`] when another branch is checked out, and the git errors.
pub(crate) fn check_commits_to(tree: &Repo, thread: &Thread) -> Result<()> {
    if !thread.untrusted {
        return Ok(());
    }

    let current = tree.branch()?;
    if current.is_empty() || current == thread.branch {
        return Ok(());
    }

    Err(Error::WorktreeGitFiles {
        path: thread.path.clone(),
        problem: format!(
            "it is on branch {current}, not the thread's {}",
            thread.branch
        ),
    })
}

/// Checks that a commit can be made in `tree`, `thread`'s worktree as [`open`] gave it: not for an
/// untrusted thread of a repository with reftable refs. Its fence opens the file of one branch, and
/// there all branches share theirs.
///
/// # Errors
///
/// [`Error::WorktreeGitFiles`] when none can, and the git errors.
pub(crate) fn check_can_commit(tree: &Repo, thread: &Thread) -> Result<()> {
    if !(thread.untrusted && tree.keeps_refs_in_reftables()?) {
        return Ok(());
    }

    Err(Error::WorktreeGitFiles {
        path: thread.path.clone(),
        problem:
            "its agents run in a sandbox, whose changes Postil does not commit in a repository \
                  with reftable refs"
                .to_owned(),
    })
}

/// Checks that `thread`'s worktree holds nothing that ending the thread would lose: no change
/// git would commit (ignored files, such as the cloned build folders, do not count), the
/// thread's branch checked out, and that branch at the commit Postil left or past it. Past it
/// is a commit the engineer made there, as the refusal tells them to, and it is theirs to
/// keep: it is on the branch, which freeing keeps. Returns the commit the thread ends at: the
/// worktree's; with no worktree on disk, the branch's when it is the tip or past it, and the
/// recorded tip otherwise. Opens the worktree only through [`open`].
///
/// # Errors
///
/// As [`open`]; [`Error::ThreadChanged`] naming what is there; and the git errors.
pub(crate) fn check(repo: &Repo, home: &Path, thread: &Thread) -> Result<String> {
    if !thread.path.is_dir() {
        // No worktree (evicted, or deleted by hand): the branch holds the thread's commits,
        // the engineer's past Postil's included, which eviction keeps. A branch gone, or
        // moved off the tip, leaves the tip, as before the thread had a branch to read.
        return match repo.branch_commit(&thread.branch)? {
            Some(commit) if commit == thread.tip || repo.is_ancestor(&thread.tip, &commit)? => {
                Ok(commit)
            }
            _ => Ok(thread.tip.clone()),
        };
    }

    let refuse = |found: String| {
        Err(Error::ThreadChanged {
            path: thread.path.clone(),
            found,
            only_here: false,
        })
    };

    let tree = open(repo, home, thread)?;
    if tree.has_merge_head()? {
        return refuse("an unfinished merge (MERGE_HEAD)".to_owned());
    }

    let changed = tree.changed()?;
    if !changed.is_empty() {
        return refuse(format!("changed files {}", changed.join(", ")));
    }

    // On the thread's branch: a commit made with `HEAD` detached, or on another branch the
    // worktree has checked out, is in no ref freeing keeps, and would be lost with it.
    let current = tree.branch()?;
    if current != thread.branch {
        let on = if current.is_empty() {
            "no branch (HEAD is detached)".to_owned()
        } else {
            format!("branch {current}")
        };

        return refuse(format!("{on}, not the thread's {}", thread.branch));
    }

    match tree.head()? {
        // At the tip, the usual case, asks git nothing more.
        Some(head) if head == thread.tip || tree.is_ancestor(&thread.tip, &head)? => Ok(head),
        head => refuse(format!(
            "the branch is at {}, which does not follow {}, where Postil left it",
            head.as_deref().unwrap_or("no commit"),
            thread.tip
        )),
    }
}

/// Checks that `thread`'s folder, on disk or not, is where Postil puts this repository's
/// worktrees, under Postil's home `home`: `<base>/worktrees/<repo>-<id>/<folder>`. Only there
/// does Postil free a folder, or git's record of one: the path comes from `threads.json`,
/// which a hand edit can point anywhere, a worktree of the engineer's on a disk not mounted
/// included. The `<id>` is not checked against the hash of [`worktrees_dir`]: a Rust release
/// may hash differently, and every thread made before would then fail this check.
///
/// # Errors
///
/// [`Error::NotAWorktree`] for a folder anywhere else.
pub(crate) fn check_place(repo: &Repo, home: &Path, thread: &Thread) -> Result<()> {
    let path = resolved(&thread.path);
    let worktrees = base_for(repo.root(), &resolved(home)).join("worktrees");
    let name = repo_name(repo.root());
    let ours = path.parent().is_some_and(|parent| {
        parent.parent() == Some(worktrees.as_path())
            && parent
                .file_name()
                .is_some_and(|folder| is_repo_folder(&name, folder))
    });

    if ours {
        Ok(())
    } else {
        Err(Error::NotAWorktree { path })
    }
}

/// Deletes everything in the trash folder `trash` ([`empty`]) on a background thread: freed
/// worktrees can hold hundreds of thousands of files. A delete cut short by a quit is
/// finished by the next call. At most one thread empties a given `trash` directory at a time;
/// calls arriving while a sweep is running set a rerun flag so newly trashed folders are not
/// stranded.
pub(crate) fn empty_trash(trash: &Path) {
    // The folders being emptied, each with whether it was asked for again meanwhile. Usable
    // after a panic: every change to it is one insert, remove or assignment.
    static ACTIVE: Mutex<BTreeMap<PathBuf, bool>> = Mutex::new(BTreeMap::new());

    let trash = trash.to_owned();
    {
        let mut active = lock(&ACTIVE);
        if let Some(again) = active.get_mut(&trash) {
            *again = true;

            return;
        }
        active.insert(trash.clone(), false);
    }

    let dir = trash.clone();
    let spawned = std::thread::Builder::new()
        .name("empty-trash".to_owned())
        .spawn(move || {
            loop {
                // One that panicked must not leave the folder marked as being emptied.
                drop(crate::panics::catch(|| empty(&dir)));

                let mut active = lock(&ACTIVE);
                if active.remove(&dir) != Some(true) {
                    break;
                }
                active.insert(dir.clone(), false);
            }
        });
    if spawned.is_err() {
        lock(&ACTIVE).remove(&trash);
    }
}

/// Deletes everything in the folder `trash`, keeping the folder. Errors are ignored: what is
/// left is tried again at the next call.
fn empty(trash: &Path) {
    let Ok(entries) = fs::read_dir(trash) else {
        return;
    };
    for entry in entries.flatten() {
        remove_tree_best_effort(&entry.path());
    }
}

/// Removes `path` recursively, retrying once after adding owner `rwx` permissions to any
/// read-only (`0o555`) directories inside `path` (never following symlinks).
fn remove_tree_best_effort(path: &Path) {
    if let Err(error) = fs::remove_dir_all(path)
        && error.kind() == io::ErrorKind::PermissionDenied
    {
        make_dirs_writable(path);
        drop(fs::remove_dir_all(path));
    }
}

fn make_dirs_writable(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;

    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };

    if !meta.file_type().is_dir() {
        return;
    }

    let mode = meta.permissions().mode();
    if mode & 0o700 != 0o700 {
        drop(fs::set_permissions(
            path,
            fs::Permissions::from_mode(mode | 0o700),
        ));
    }

    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            make_dirs_writable(&entry.path());
        }
    }
}

/// The trash folder where [`free`] moves the worktrees of the repository at `root`, given
/// Postil's home `home`: `trash/` beside `worktrees/`, on the same volume, so the move is a
/// rename.
pub(crate) fn trash_for(root: &Path, home: &Path) -> PathBuf {
    base_for(root, &resolved(home)).join("trash")
}

/// The folder that holds Postil's folders for the repository at `root`: Postil's home `home`
/// when both are on one volume, else `.postil` at the root of the repository's volume, so
/// clones stay on one volume. A repository that is its volume's root uses the home folder all
/// the same: a folder there would be inside the repository.
fn base_for(root: &Path, home: &Path) -> PathBuf {
    if device(home) == device(root) {
        return home.to_owned();
    }
    let volume = volume_root(root);
    if volume == root {
        home.to_owned()
    } else {
        volume.join(".postil")
    }
}

/// The folder that holds the worktrees of the repository at `root`, given Postil's home
/// folder `home`, resolved.
fn worktrees_dir(root: &Path, home: &Path) -> PathBuf {
    let base = base_for(root, home);
    let name = repo_name(root);
    let mut hasher = DefaultHasher::new();
    root.hash(&mut hasher);

    #[expect(
        clippy::cast_possible_truncation,
        reason = "eight hex digits tell repositories of one name apart; the rest is not needed"
    )]
    let id = hasher.finish() as u32;

    base.join("worktrees").join(format!("{name}-{id:08x}"))
}

/// Whether `folder` is a folder of worktrees of a repository named `name`, whatever the id
/// after it ([`worktrees_dir`]): `<name>-` and eight hex digits, so `app` does not take
/// `app-web-1a2b3c4d`.
fn is_repo_folder(name: &str, folder: &std::ffi::OsStr) -> bool {
    folder
        .to_str()
        .and_then(|folder| folder.strip_prefix(name)?.strip_prefix('-'))
        .is_some_and(|id| id.len() == 8 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// The name that starts the folder of the repository at `root`'s worktrees: its folder's,
/// with each colon a dash, which keeps colons out of worktrees' paths ([`plan`]).
fn repo_name(root: &Path) -> String {
    root.file_name().map_or_else(
        || "repository".to_owned(),
        |name| name.to_string_lossy().replace(':', "-"),
    )
}

/// `path` with its symbolic links resolved: its nearest ancestor that exists, resolved, and
/// the rest of `path` after it. Postil's home may not be made yet.
fn resolved(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(real) = ancestor.canonicalize() {
            let rest = path
                .strip_prefix(ancestor)
                .expect("an ancestor of `path` is a prefix of it");
            return real.join(rest);
        }
    }
    path.to_owned()
}

/// The device of `path`, or of its nearest ancestor that exists: Postil's home may not be
/// made yet.
fn device(path: &Path) -> Option<u64> {
    path.ancestors()
        .find_map(|ancestor| fs::metadata(ancestor).ok())
        .map(|metadata| metadata.dev())
}

/// The topmost ancestor of `path` on the same device: its volume's mount point.
fn volume_root(path: &Path) -> PathBuf {
    let own = device(path);
    path.ancestors()
        .take_while(|ancestor| device(ancestor) == own)
        .last()
        .unwrap_or(path)
        .to_owned()
}

/// The branch for thread folder `folder` (`r3`), named from `title`: `postil/r3-` and up to
/// [`SLUG_LENGTH`] lowercase letters, digits and dashes from it, or `postil/r3` when it has
/// none. Always a valid branch name: it holds no character `git check-ref-format` refuses.
fn branch_name(folder: &str, title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars().map(|c| c.to_ascii_lowercase()) {
        if slug.len() == SLUG_LENGTH {
            break;
        }
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }

    let slug = slug.trim_end_matches('-');

    if slug.is_empty() {
        format!("postil/{folder}")
    } else {
        format!("postil/{folder}-{slug}")
    }
}

/// `name`, or when a branch has it already, the first of `name-2`, `name-3`… none has.
/// Branches are shared by every working tree of a repository, and each numbers its runs from
/// R1: the main checkout's R1 and a linked worktree's R1 would claim one branch.
fn free_branch(repo: &Repo, name: &str) -> Result<String> {
    let mut free = name.to_owned();
    let mut n = 1;
    while repo.branch_commit(&free)?.is_some() {
        n += 1;
        free = format!("{name}-{n}");
    }

    Ok(free)
}

/// `threads.json` of `repo`.
fn threads_file(repo: &Repo) -> PathBuf {
    repo.runs_dir().with_file_name("threads.json")
}

/// Reads the record at `file`: no file is no threads.
fn read(file: &Path) -> Result<Threads> {
    let problem = |problem: String| Error::ReadThreads {
        path: file.to_owned(),
        problem,
    };
    let json = match fs::read(file) {
        Ok(json) => json,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(Threads {
                version: THREADS_VERSION,
                threads: Vec::new(),
            });
        }
        Err(error) => return Err(problem(error.to_string())),
    };

    // A record of a version not read here is refused, and so never written over: read as
    // empty, the worktree sweep would free the worktrees of live threads.
    match parse_versioned(&json, THREADS_VERSION) {
        Err(Versioned::Other(version)) if THREADS_VERSIONS_READ.contains(&version) => {
            serde_json::from_slice::<Threads>(&json)
                .map(|older| Threads {
                    version: THREADS_VERSION,
                    ..older
                })
                .map_err(|error| problem(error.to_string()))
        }
        Err(Versioned::Other(version)) => Err(problem(other_version(version, THREADS_VERSION))),
        Err(Versioned::Parse(error)) => Err(problem(error.to_string())),
        Ok(threads) => Ok(threads),
    }
}

/// Reads the record, lets `update` change its threads, and writes it, under the lock. An
/// `update` that fails writes nothing.
fn change(repo: &Repo, update: impl FnOnce(&mut Vec<Thread>) -> Result<()>) -> Result<()> {
    let file = threads_file(repo);
    let lock_path = file.with_extension("lock");
    // Bounded wait matches `notes::lock` so a stalled process never wedges a page worker.
    // A lock held too long is a conflict to try again (409), as for the review file.
    let _lock = crate::files::lock(&lock_path).map_err(|error| match error {
        TryLockError::WouldBlock => Error::RecordLocked {
            record: Record::Threads,
            path: lock_path.clone(),
            seconds: crate::files::LOCK_WAIT.as_secs(),
        },
        TryLockError::Error(source) => Error::WriteThreads {
            path: lock_path.clone(),
            source,
        },
    })?;

    let mut threads = read(&file)?;
    update(&mut threads.threads)?;

    save_json(&file, &threads).map_err(|source| Error::WriteThreads { path: file, source })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use std::time::{Duration, Instant};

    /// Commits are out of date only against a head read after the last push was recorded;
    /// a tip GitHub has as its head was pushed, from wherever.
    #[test]
    fn commits_are_out_of_date_only_against_a_head_read_since_the_last_push() {
        let pr = PullRequest {
            url: "https://github.com/o/r/pull/19".to_owned(),
            state: PullState::Open,
            is_draft: None,
            is_draft_at: None,
            last_pushed: Some("87d217a".to_owned()),
            last_pushed_at: Some(1_000),
            target_ref: None,
        };
        let at = |tip, head, read| unpushed(&pr, tip, head, read);
        assert_eq!(
            at("87d217a", Some("93417da"), Some(2_000)),
            Unpushed::Nothing
        );
        assert_eq!(at("", Some("93417da"), Some(2_000)), Unpushed::Nothing);
        assert_eq!(
            at("f0ae8ac", Some("87d217a"), Some(2_000)),
            Unpushed::ToPush
        );
        assert_eq!(
            at("f0ae8ac", Some("93417da"), Some(2_000)),
            Unpushed::OutOfDate
        );
        assert_eq!(
            at("f0ae8ac", Some("93417da"), Some(1_000)),
            Unpushed::OutOfDate
        );

        // Read before the push was recorded, while Postil's own change settles, or not read.
        assert_eq!(at("f0ae8ac", Some("93417da"), Some(999)), Unpushed::ToPush);
        assert_eq!(at("f0ae8ac", Some("93417da"), None), Unpushed::ToPush);
        assert_eq!(at("f0ae8ac", None, Some(2_000)), Unpushed::ToPush);

        // Pushed from a terminal: GitHub's head is the tip.
        assert_eq!(
            at("f0ae8ac", Some("f0ae8ac"), Some(2_000)),
            Unpushed::Nothing
        );

        // A record from before the time was kept: any head read counts.
        let old = PullRequest {
            last_pushed_at: None,
            ..pr.clone()
        };
        assert_eq!(
            unpushed(&old, "f0ae8ac", Some("93417da"), Some(5)),
            Unpushed::OutOfDate
        );

        let never = PullRequest {
            last_pushed: None,
            ..pr.clone()
        };
        assert_eq!(
            unpushed(&never, "f0ae8ac", Some("93417da"), Some(2_000)),
            Unpushed::Nothing
        );
    }

    /// A nested build folder goes into the worktree only through folders of its own: not into
    /// a folder it lacks, nor through a symlink that leads out of it.
    #[test]
    fn a_nested_folder_is_placed_only_inside_the_worktree() {
        let dir = TempDir::new("thread-inside");
        let root = dir.path().join("worktree");
        let outside = dir.path().join("shared-web");

        fs::create_dir_all(root.join("tests/e2e")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("web")).unwrap();

        assert!(inside(&root, &root.join("tests/e2e/node_modules")));
        assert!(inside(&root, &root.join("target")));
        assert!(
            !inside(&root, &root.join("scratch/cache")),
            "no such folder"
        );
        assert!(
            !inside(&root, &root.join("web/node_modules")),
            "through a symlink"
        );
    }

    #[test]
    fn a_cp_that_fails_saying_nothing_says_how_it_ended() {
        use std::os::unix::process::ExitStatusExt;

        let output = |raw, stderr: &[u8]| std::process::Output {
            status: std::process::ExitStatus::from_raw(raw),
            stdout: Vec::new(),
            stderr: stderr.to_vec(),
        };
        assert_eq!(cp_failure(&output(256, b"cp: no space\n")), "cp: no space");
        assert_eq!(cp_failure(&output(9, b" \n")), "cp signal: 9 (SIGKILL)");
        assert_eq!(cp_failure(&output(256, b"")), "cp exit status: 1");
    }

    #[test]
    fn a_repository_on_another_volume_keeps_its_folders_at_that_volume_s_root() {
        let dir = TempDir::new("thread-places");
        let home = resolved(&dir.path().join(".postil"));
        let on_home = dir.path().join("repo");
        assert_eq!(
            base_for(&on_home, &home),
            home,
            "one volume: the home folder"
        );

        // `/dev` is its own file system (devfs) on macOS and Linux, apart from the home
        // folder's, and a repository below it is on that volume.
        let elsewhere = Path::new("/dev/fd");
        assert_ne!(device(elsewhere), device(&home));
        assert_eq!(base_for(elsewhere, &home), Path::new("/dev/.postil"));

        // A repository that is its volume's root: the folder would be inside it.
        assert_eq!(base_for(Path::new("/dev"), &home), home);
        assert_eq!(trash_for(elsewhere, &home), Path::new("/dev/.postil/trash"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn the_errors_of_a_volume_that_cannot_clone_read_as_the_kinds_clone_or_copy_refuses() {
        // `clone_or_copy` refuses a full copy by these kinds, and std does not document the
        // mapping from errno: ENOTSUP and EXDEV on macOS.
        assert_eq!(
            io::Error::from_raw_os_error(45).kind(),
            io::ErrorKind::Unsupported
        );
        assert_eq!(
            io::Error::from_raw_os_error(18).kind(),
            io::ErrorKind::CrossesDevices
        );
    }

    #[test]
    fn a_worktree_s_path_never_holds_a_colon() {
        let dir = TempDir::new("thread-colon");
        let root = dir.path().join("a:b");
        fs::create_dir(&root).unwrap();

        let repo = Repo::init(&root).unwrap();

        // A colon in the repository's name becomes a dash.
        let thread = plan(&repo, Some(&dir.path().join("home")), "R1", "abc", "t").unwrap();
        let folder = thread.path.parent().unwrap().file_name().unwrap();
        assert!(folder.to_string_lossy().starts_with("a-b-"), "{thread:?}");

        // One in Postil's home cannot be changed, so no thread is made there.
        let error = plan(&repo, Some(&dir.path().join("ho:me")), "R1", "abc", "t").unwrap_err();
        assert!(matches!(error, Error::ColonInPath { .. }), "{error:?}");
    }

    #[test]
    fn the_record_is_pretty_json_ending_in_a_newline_byte_for_byte() {
        let dir = TempDir::new("thread-bytes");
        let file = dir.path().join("threads.json");
        let thread = |id: &str, mode| {
            let path = PathBuf::from(format!("/home/.postil/worktrees/app-0a1b2c3d/{id}"));

            Thread {
                base: Some("trunk".to_owned()),
                tip: "t1".to_owned(),
                last_run: 7,
                mode,
                ..Thread::new(id, path, format!("postil/{id}-fix"), "f0")
            }
        };
        let threads = Threads {
            version: THREADS_VERSION,
            threads: vec![thread("r1", Mode::Work), thread("r2", Mode::Read)],
        };

        save_json(&file, &threads).unwrap();

        let entry = |id: &str, mode: &str| {
            format!(
                "    {{\n      \"id\": \"{id}\",\n      \"path\": \
                 \"/home/.postil/worktrees/app-0a1b2c3d/{id}\",\n      \"branch\": \
                 \"postil/{id}-fix\",\n      \"fork\": \"f0\",\n      \"base\": \"trunk\",\n      \
                 \"tip\": \"t1\",\n      \"lastRun\": 7,\n      \"state\": \"open\",\n      \
                 \"mode\": \"{mode}\"\n    }}"
            )
        };
        let expected = format!(
            "{{\n  \"version\": 10,\n  \"threads\": [\n{},\n{}\n  ]\n}}\n",
            entry("r1", "work"),
            entry("r2", "read")
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
    }

    /// A record of version 6, from before `lastPushedAt`, of version 7, from before `session`,
    /// of version 8, from before `isDraftAt`, or of version 9, from before a session's `effort`,
    /// is read as it is and written back as version 10; one of version 5, or of a later
    /// version, is refused and left as it is.
    #[test]
    fn an_older_record_this_build_reads_is_written_back_as_version_10() {
        let dir = TempDir::new("thread-version-6");
        let repo = Repo::init(dir.path()).unwrap();
        let file = threads_file(&repo);
        fs::create_dir_all(file.parent().unwrap()).unwrap();

        let record = |version: u32| {
            format!(
                r#"{{"version": {version}, "threads": [{{"id": "R1", "path": "/w/R1",
                "branch": "postil/r1", "fork": "f0", "tip": "t1", "lastRun": 1,
                "state": "open", "mode": "work", "pullRequest": {{"url": "u",
                "state": "open", "lastPushed": "f0"}}}}]}}"#
            )
        };
        for version in [6, 7, 8, 9] {
            fs::write(&file, record(version)).unwrap();

            let read = all(&repo).unwrap();
            let pull = read[0].pull_request.as_ref().unwrap();
            assert_eq!((pull.last_pushed_at, pull.is_draft_at), (None, None));
            assert_eq!(read[0].session, None);
            change(&repo, |_| Ok(())).unwrap();

            let written = fs::read_to_string(&file).unwrap();
            assert!(written.starts_with("{\n  \"version\": 10,"), "{written}");
        }

        for version in [5, 11] {
            fs::write(&file, record(version)).unwrap();

            let error = all(&repo).unwrap_err().to_string();
            assert!(error.contains(&format!("version {version}")), "{error}");
            assert_eq!(fs::read_to_string(&file).unwrap(), record(version));
        }
    }

    /// Each open pull request of the threads takes the draft state GitHub was read with, its
    /// URL compared in any case and with a trailing slash; a merged or closed one, and one not
    /// read, keep theirs, and a record that holds them all already is not written.
    #[test]
    fn threads_follow_the_draft_state_read_of_their_open_pull_requests() {
        let dir = TempDir::new("thread-follow-drafts");
        let repo = Repo::init(dir.path()).unwrap();
        let file = threads_file(&repo);
        fs::create_dir_all(file.parent().unwrap()).unwrap();

        let thread = |id: &str, number: u32, state: &str, draft: &str| {
            format!(
                r#"{{"id": "{id}", "path": "/w/{id}", "branch": "postil/{id}", "fork": "f0",
                "tip": "t1", "lastRun": 1, "state": "open", "mode": "work", "pullRequest":
                {{"url": "https://github.com/o/r/pull/{number}", "state": "{state}"{draft}}}}}"#
            )
        };
        let record = [
            thread("R1", 23, "open", r#", "isDraft": true"#),
            thread("R2", 24, "open", ""),
            thread("R3", 25, "merged", r#", "isDraft": true"#),
            thread("R4", 26, "open", r#", "isDraft": true"#),
            thread("R5", 23, "open", r#", "isDraft": true"#),
        ]
        .join(",");

        fs::write(&file, format!(r#"{{"version": 9, "threads": [{record}]}}"#)).unwrap();

        let draft_of = |id: &str| {
            find(&repo, id)
                .unwrap()
                .unwrap()
                .pull_request
                .unwrap()
                .is_draft
        };

        let read = [
            ("HTTPS://github.com/O/R/pull/23/", false),
            ("https://github.com/o/r/pull/24", true),
            ("https://github.com/o/r/pull/25", false),
        ];
        assert_eq!(
            follow_drafts(&repo, &read, Some(100)).unwrap(),
            ["R1", "R2", "R5"]
        );
        assert_eq!(draft_of("R1"), Some(false));
        assert_eq!(draft_of("R2"), Some(true));
        assert_eq!(draft_of("R3"), Some(true), "a merged one keeps its own");
        assert_eq!(draft_of("R4"), Some(true), "one not read keeps its own");
        assert_eq!(draft_of("R5"), Some(false));

        let learned = |id: &str| {
            find(&repo, id)
                .unwrap()
                .unwrap()
                .pull_request
                .unwrap()
                .is_draft_at
        };
        assert_eq!(learned("R1"), Some(100));
        assert_eq!(learned("R4"), None);

        // Held already: nothing is written, a record left as it is included.
        let written: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
        // Compact: a write would make it pretty again.
        let before = serde_json::to_string(&written).unwrap();
        fs::write(&file, &before).unwrap();
        assert_eq!(
            follow_drafts(&repo, &read, Some(200)).unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), before);

        // Back to draft on GitHub: so in the thread.
        let back = [("https://github.com/o/r/pull/23", true)];
        assert_eq!(
            follow_drafts(&repo, &back, Some(300)).unwrap(),
            ["R1", "R5"]
        );
        assert_eq!(draft_of("R1"), Some(true));
        assert_eq!(learned("R1"), Some(300));
    }

    /// A read of GitHub that started before a thread learned its pull request's draft state (a
    /// Ready recorded while the read ran) does not take it back; one that started after does,
    /// and a change Postil just made always does.
    #[test]
    fn a_read_started_before_a_ready_leaves_the_thread_ready() {
        let dir = TempDir::new("thread-follow-drafts-stale");
        let repo = Repo::init(dir.path()).unwrap();
        let file = threads_file(&repo);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            r#"{"version": 9, "threads": [{"id": "R1", "path": "/w/R1", "branch": "postil/r1",
            "fork": "f0", "tip": "t1", "lastRun": 1, "state": "open", "mode": "work",
            "pullRequest": {"url": "https://github.com/o/r/pull/23", "state": "open",
            "isDraft": false, "isDraftAt": 500}}]}"#,
        )
        .unwrap();

        let pull = || find(&repo, "R1").unwrap().unwrap().pull_request.unwrap();
        let draft = [("https://github.com/o/r/pull/23", true)];

        for stale in [499, 500] {
            let changed = follow_drafts(&repo, &draft, Some(stale)).unwrap();
            assert_eq!(changed, Vec::<String>::new(), "read at {stale}");
        }

        assert_eq!(
            (pull().is_draft, pull().is_draft_at),
            (Some(false), Some(500))
        );

        assert_eq!(follow_drafts(&repo, &draft, Some(501)).unwrap(), ["R1"]);
        assert_eq!(
            (pull().is_draft, pull().is_draft_at),
            (Some(true), Some(501))
        );

        // Marked ready by Postil now: taken whatever was read, and stamped now.
        let ready = [("https://github.com/o/r/pull/23", false)];
        let before = crate::usage::now_secs();

        assert_eq!(follow_drafts(&repo, &ready, None).unwrap(), ["R1"]);
        assert_eq!(pull().is_draft, Some(false));
        assert!(pull().is_draft_at.is_some_and(|at| at >= before));
    }

    /// A thread's session is written with every field it holds, and read back the same; one
    /// with a field this build does not know is refused, as the whole record is.
    #[test]
    fn a_thread_s_session_is_written_and_read_back() {
        let dir = TempDir::new("thread-session");
        let repo = Repo::init(dir.path()).unwrap();
        let file = threads_file(&repo);
        fs::create_dir_all(file.parent().unwrap()).unwrap();

        let session = |extra: &str| {
            format!(
                r#"{{"version": 9, "threads": [{{"id": "R1", "path": "/w/R1",
                "branch": "postil/r1", "fork": "f0", "tip": "t1", "lastRun": 1,
                "state": "open", "mode": "work", "session": {{"id": "S9", "run": "R2",
                "agent": "Claude", "command": "claude-agent-acp", "model": "opus",
                "cwd": "/w/R1", "mcp": true, "sandboxed": false{extra}}}}}]}}"#
            )
        };
        fs::write(&file, session("")).unwrap();

        let read = all(&repo).unwrap();
        let expected = AgentSession {
            id: "S9".to_owned(),
            run: "R2".to_owned(),
            agent: "Claude".to_owned(),
            command: "claude-agent-acp".to_owned(),
            model: Some("opus".to_owned()),
            effort: None,
            cwd: PathBuf::from("/w/R1"),
            mcp: true,
            sandboxed: false,
        };
        assert_eq!(read[0].session.as_ref(), Some(&expected));
        change(&repo, |_| Ok(())).unwrap();
        assert_eq!(all(&repo).unwrap()[0].session.as_ref(), Some(&expected));
        fs::write(&file, session(r#", "fork": true"#)).unwrap();

        let error = all(&repo).unwrap_err().to_string();
        assert!(error.contains("unknown field `fork`"), "{error}");
    }

    #[test]
    fn a_change_while_another_writer_holds_the_lock_is_a_conflict_and_writes_nothing() {
        let dir = TempDir::new("thread-locked");
        let repo = Repo::init(dir.path()).unwrap();
        let file = threads_file(&repo);
        fs::create_dir_all(file.parent().unwrap()).unwrap();

        let held = fs::File::create(file.with_extension("lock")).unwrap();
        held.lock().unwrap();

        let error = change(&repo, |_| Ok(())).unwrap_err();
        assert!(matches!(error, Error::RecordLocked { .. }), "{error:?}");
        assert!(!file.exists(), "nothing was written");

        drop(held);
        change(&repo, |_| Ok(())).unwrap();
        assert!(file.exists());
    }

    #[test]
    fn emptying_the_trash_deletes_everything_in_it_and_keeps_the_folder() {
        let dir = TempDir::new("thread-trash");
        let trash = dir.path().join("trash");
        fs::create_dir_all(trash.join("r1-1-0/target/debug")).unwrap();
        fs::write(trash.join("r1-1-0/target/debug/app"), "built\n").unwrap();
        fs::create_dir_all(trash.join("r2-1-1")).unwrap();

        empty(&trash);

        assert_eq!(fs::read_dir(&trash).unwrap().count(), 0);
    }

    #[test]
    fn a_branch_takes_a_clean_slug_from_the_note_and_none_when_nothing_is_left() {
        assert_eq!(
            branch_name("r3", "Fix the parser: it drops `..` paths!"),
            "postil/r3-fix-the-parser-it-drops-paths"
        );
        assert_eq!(branch_name("r12", "  ~^:?*[\\ "), "postil/r12");

        let long = branch_name("r1", &"word ".repeat(20));
        assert!(long.len() <= "postil/r1-".len() + SLUG_LENGTH, "{long}");
        assert!(!long.ends_with('-'), "{long}");
    }

    /// A branch another working tree of the repository already has (its own R1's) is not
    /// claimed again: the thread takes the next free name.
    #[test]
    fn a_thread_s_branch_is_one_no_other_working_tree_has() {
        let dir = TempDir::new("thread-branch-taken");
        let repo = Repo::init(dir.path()).unwrap();

        git(
            dir.path(),
            &["commit", "--quiet", "--allow-empty", "-m", "tip"],
        );

        let tip = git(dir.path(), &["rev-parse", "HEAD"]);
        let home = dir.path().join("home");
        let planned = |title: &str| plan(&repo, Some(&home), "R1", &tip, title).unwrap().branch;
        assert_eq!(planned("Σωστό"), "postil/r1");
        git(dir.path(), &["branch", "postil/r1"]);
        assert_eq!(planned("Σωστό"), "postil/r1-2");
        git(dir.path(), &["branch", "postil/r1-2"]);
        assert_eq!(planned("Σωστό"), "postil/r1-3");
        assert_eq!(planned("typo"), "postil/r1-typo");
    }

    /// A new thread's worktree git could not check out leaves no branch behind: none names it.
    #[test]
    fn a_worktree_that_cannot_be_checked_out_leaves_no_branch() {
        let dir = TempDir::new("thread-make-fails");
        let repo = Repo::init(dir.path()).unwrap();

        fs::write(dir.path().join(".gitattributes"), "*.txt filter=broken\n").unwrap();
        fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        git(dir.path(), &["add", "--all"]);
        git(dir.path(), &["commit", "--quiet", "-m", "tip"]);
        git(dir.path(), &["config", "filter.broken.smudge", "false"]);
        git(dir.path(), &["config", "filter.broken.required", "true"]);

        let tip = git(dir.path(), &["rev-parse", "HEAD"]);
        let home = dir.path().join("home");
        let thread = plan(&repo, Some(&home), "R1", &tip, "typo").unwrap();
        make(&repo, &thread).unwrap_err();
        assert_eq!(repo.branch_commit(&thread.branch).unwrap(), None);
    }

    /// Runs git in `dir` with `args`, and returns its output trimmed.
    fn git(dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    #[test]
    fn a_thread_with_no_worktree_ends_at_its_branch_only_when_the_branch_follows_the_tip() {
        let dir = TempDir::new("thread-check-gone");
        let repo = Repo::init(dir.path()).unwrap();

        git(
            dir.path(),
            &["commit", "--quiet", "--allow-empty", "-m", "tip"],
        );

        let tip = git(dir.path(), &["rev-parse", "HEAD"]);
        let gone = dir.path().join("gone/r1");
        let thread = Thread::new("r1", gone, "postil/r1".to_owned(), &tip);
        // No branch: the tip.
        assert_eq!(check(&repo, dir.path(), &thread).unwrap(), tip);

        // A branch past the tip: the engineer's commit there is where the thread ends.
        git(dir.path(), &["branch", "postil/r1"]);
        git(dir.path(), &["checkout", "--quiet", "postil/r1"]);
        git(
            dir.path(),
            &["commit", "--quiet", "--allow-empty", "-m", "theirs"],
        );

        let past = git(dir.path(), &["rev-parse", "HEAD"]);
        assert_eq!(check(&repo, dir.path(), &thread).unwrap(), past);

        // A branch moved off the tip, onto history of its own: the tip.
        git(dir.path(), &["checkout", "--quiet", "--orphan", "other"]);
        git(
            dir.path(),
            &["commit", "--quiet", "--allow-empty", "-m", "unrelated"],
        );
        git(dir.path(), &["branch", "--force", "postil/r1", "other"]);
        assert_eq!(check(&repo, dir.path(), &thread).unwrap(), tip);
    }

    /// Postil's git works in an untrusted thread's worktree only while its git files are plain ones
    /// and its branch names a commit, and commits there only on the thread's branch.
    #[test]
    fn an_untrusted_worktree_is_opened_only_with_the_git_files_git_wrote() {
        let dir = TempDir::new("thread-git-files");
        let root = dir.path().join("app");
        fs::create_dir(&root).unwrap();

        let repo = Repo::init(&root).unwrap();
        git(
            &root,
            &["commit", "--quiet", "--allow-empty", "-m", "first"],
        );
        let fork = git(&root, &["rev-parse", "HEAD"]);
        let engineers = git(&root, &["symbolic-ref", "HEAD"]);
        let home = dir.path().join("home");

        let mut thread = plan(&repo, Some(&home), "R1", &fork, "Fix").unwrap();
        thread.untrusted = true;
        make(&repo, &thread).unwrap();
        let tree = open(&repo, &home, &thread).unwrap();
        check_commits_to(&tree, &thread).unwrap();

        let record = repo.worktree_record(&thread.path).unwrap().unwrap();
        let common = root.join(".git");
        let elsewhere = dir.path().join("elsewhere");
        fs::write(&elsewhere, "kept\n").unwrap();
        let refused = |thread: &Thread| {
            matches!(
                open(&repo, &home, thread),
                Err(Error::WorktreeGitFiles { .. })
            )
        };

        for file in [
            record.join("COMMIT_EDITMSG"),
            record.join("logs/HEAD"),
            common.join("logs/refs/heads").join(&thread.branch),
        ] {
            let before = fs::read(&file).ok();
            drop(fs::remove_file(&file));
            std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
            assert!(refused(&thread), "{}", file.display());

            // A trusted thread's agent runs in no sandbox, and its worktree is not looked at.
            thread.untrusted = false;
            assert!(!refused(&thread), "{}", file.display());
            thread.untrusted = true;

            fs::remove_file(&file).unwrap();
            if let Some(before) = before {
                fs::write(&file, before).unwrap();
            }
            assert!(!refused(&thread), "{}", file.display());
        }

        // The socket of git's own file monitor is git's; one of another name is not.
        for (name, gits) in [("fsmonitor--daemon.ipc", true), ("other.ipc", false)] {
            // A socket's path holds 104 bytes at most: bound here by a short one, then moved.
            let short = PathBuf::from(format!("/tmp/postil-{}.ipc", std::process::id()));
            drop(std::os::unix::net::UnixListener::bind(&short).unwrap());
            fs::rename(&short, record.join(name)).unwrap();
            assert_eq!(!refused(&thread), gits, "{name}");
            fs::remove_file(record.join(name)).unwrap();
        }

        let reference = common.join("refs/heads").join(&thread.branch);
        let commit = fs::read(&reference).unwrap();
        fs::write(&reference, format!("ref: {engineers}\n")).unwrap();
        assert!(refused(&thread));
        fs::write(&reference, commit).unwrap();

        fs::write(record.join("HEAD"), format!("ref: {engineers}\n")).unwrap();
        let tree = open(&repo, &home, &thread).unwrap();
        let error = check_commits_to(&tree, &thread).unwrap_err();
        assert!(
            error.to_string().contains("not the thread's postil/r1-fix"),
            "{error}"
        );

        fs::write(record.join("HEAD"), format!("{fork}\n")).unwrap();
        let tree = open(&repo, &home, &thread).unwrap();
        check_commits_to(&tree, &thread).unwrap();
    }

    /// With reftable refs a pull request's thread can be reviewed and discarded, not committed to.
    #[test]
    fn an_untrusted_thread_with_reftable_refs_is_opened_and_checked_but_takes_no_commit() {
        #[cfg(target_os = "macos")]
        let dir = TempDir::outside_temporary_folders("thread-reftable");
        #[cfg(not(target_os = "macos"))]
        let dir = Some(TempDir::new("thread-reftable"));
        let Some(dir) = dir else {
            return;
        };
        let root = dir.path().join("app");
        fs::create_dir(&root).unwrap();
        let made = std::process::Command::new("git")
            .args(["init", "--quiet", "--ref-format=reftable"])
            .arg(&root)
            .output()
            .unwrap();
        if !made.status.success() {
            eprintln!("skipped: this git knows no reftable refs");

            return;
        }

        let repo = Repo::open(&root).unwrap();
        fs::write(root.join("a.txt"), "one\n").unwrap();
        git(&root, &["add", "a.txt"]);
        git(&root, &["commit", "--quiet", "-m", "first"]);
        let fork = git(&root, &["rev-parse", "HEAD"]);
        let home = dir.path().join("home");
        let mut thread = plan(&repo, Some(&home), "R1", &fork, "Fix").unwrap();
        thread.untrusted = true;
        make(&repo, &thread).unwrap();

        let tree = open(&repo, &home, &thread).unwrap();
        check_commits_to(&tree, &thread).unwrap();
        assert_eq!(tree.commit_all("nothing to commit").unwrap(), fork);
        assert_eq!(check(&repo, &home, &thread).unwrap(), fork);

        let error = check_can_commit(&tree, &thread).unwrap_err();
        assert!(error.to_string().contains("reftable"), "{error}");
        thread.untrusted = false;
        check_can_commit(&tree, &thread).unwrap();

        // What a reviewer that may only read changed all the same is undone.
        fs::write(thread.path.join("a.txt"), "changed\n").unwrap();
        fs::write(thread.path.join("left.txt"), "left\n").unwrap();
        tree.reset_to(&thread.branch, &thread.tip).unwrap();
        assert_eq!(tree.changed().unwrap(), Vec::<String>::new());
        assert_eq!(tree.branch().unwrap(), thread.branch);
        let read = fs::read_to_string(thread.path.join("a.txt")).unwrap();
        assert_eq!(read, "one\n");

        // Unlike a commit, which moves the branch.
        fs::write(thread.path.join("a.txt"), "two\n").unwrap();
        #[cfg(target_os = "macos")]
        assert!(tree.commit_all("own").is_err());
    }

    /// What an untrusted thread's agent does to the git files once they were looked at leads
    /// Postil's git nowhere: it writes the thread's own branch and worktree, and nothing else.
    #[cfg(target_os = "macos")]
    #[test]
    fn postil_s_git_writes_nothing_outside_an_untrusted_worktree() {
        if !crate::sandbox::sandbox_works() {
            eprintln!("skipped: sandbox-exec does not work here, as inside another sandbox");

            return;
        }

        let Some(dir) = TempDir::outside_temporary_folders("thread-fence") else {
            eprintln!("skipped: the build folder is in a temporary folder");

            return;
        };
        let root = dir.path().join("app");
        fs::create_dir(&root).unwrap();

        // `Repo::init` would take the checkout of Postil that the build folder is in.
        git(&root, &["init", "--quiet"]);
        let repo = Repo::open(&root).unwrap();
        assert_eq!(repo.root(), root, "never the checkout around it");
        git(&root, &["config", "rerere.enabled", "true"]);
        git(
            &root,
            &["commit", "--quiet", "--allow-empty", "-m", "first"],
        );
        let fork = git(&root, &["rev-parse", "HEAD"]);
        let engineers = git(&root, &["symbolic-ref", "HEAD"]);
        let home = dir.path().join("home");
        let mut thread = plan(&repo, Some(&home), "R1", &fork, "Fix").unwrap();
        thread.untrusted = true;
        make(&repo, &thread).unwrap();
        // As git leaves it once it packed the refs: with no folder for the thread's branch.
        git(&root, &["pack-refs", "--all"]);

        let tree = open(&repo, &home, &thread).unwrap();
        fs::write(thread.path.join("a.txt"), "one\n").unwrap();
        let own = tree.commit_all("own").unwrap();
        assert_eq!(git(&root, &["rev-parse", &thread.branch]), own);

        // The rest of what Postil does there works inside the fence too.
        git(&root, &["checkout", "--quiet", "-b", "theirs"]);
        fs::write(root.join("a.txt"), "theirs\n").unwrap();
        git(&root, &["add", "a.txt"]);
        git(&root, &["commit", "--quiet", "-m", "theirs"]);
        let theirs = git(&root, &["rev-parse", "HEAD"]);
        git(&root, &["checkout", "--quiet", "-"]);
        // Made by the commit above; without it git would make it at the first conflict.
        fs::remove_dir(root.join(".git/rr-cache")).unwrap();
        assert!(matches!(
            tree.merge_no_commit(&theirs).unwrap(),
            crate::repo::MergeStart::Conflicts(_)
        ));
        tree.abort_merge().unwrap();
        tree.merge_no_commit(&theirs).unwrap();
        fs::write(thread.path.join("a.txt"), "both\n").unwrap();
        git(&thread.path, &["add", "a.txt"]);
        let own = tree.commit_all("both").unwrap();
        fs::write(thread.path.join("b.txt"), "left\n").unwrap();
        assert_eq!(tree.changed().unwrap(), ["b.txt"]);
        tree.keep_worktree(&own, "fix").unwrap().expect("kept");
        tree.reset_to(&thread.branch, &own).unwrap();
        assert_eq!(tree.changed().unwrap(), Vec::<String>::new());

        // Put there after `open` looked.
        let record = repo.worktree_record(&thread.path).unwrap().unwrap();
        let elsewhere = dir.path().join("elsewhere");
        fs::write(&elsewhere, "kept\n").unwrap();
        let message = record.join("COMMIT_EDITMSG");
        fs::remove_file(&message).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &message).unwrap();
        fs::write(thread.path.join("a.txt"), "two\n").unwrap();
        // Git puts a file of its own in place of one it may not write through.
        drop(tree.commit_all("led away"));
        assert_eq!(fs::read_to_string(&elsewhere).unwrap(), "kept\n");

        fs::write(record.join("HEAD"), format!("ref: {engineers}\n")).unwrap();
        tree.commit_all("on the engineer's branch").unwrap_err();
        assert_eq!(git(&root, &["rev-parse", &engineers]), fork);
    }

    #[test]
    fn a_pull_request_s_thread_of_an_older_version_is_marked_untrusted() {
        let dir = TempDir::new("thread-mark");
        let repo = Repo::init(dir.path()).unwrap();
        for id in ["R1", "R2"] {
            let path = dir.path().join(id);
            let thread = Thread::new(id, path, format!("postil/{id}"), "f");
            add(&repo, &thread).unwrap();
        }

        mark_untrusted(&repo, &HashSet::from(["R2", "R9"])).unwrap();

        let marked: Vec<_> = all(&repo)
            .unwrap()
            .into_iter()
            .map(|thread| (thread.id, thread.untrusted))
            .collect();
        assert_eq!(marked, [("R1".to_owned(), false), ("R2".to_owned(), true)]);
    }

    #[test]
    fn only_a_folder_in_a_repository_s_worktrees_folder_is_postil_s_to_free() {
        let dir = TempDir::new("thread-place");
        let root = dir.path().join("app");
        fs::create_dir(&root).unwrap();

        let repo = Repo::init(&root).unwrap();
        let home = dir.path().join("home");
        let worktrees = base_for(repo.root(), &resolved(&home)).join("worktrees");
        let folder = format!("{}-0a1b2c3d", repo_name(repo.root()));
        let place = |path: PathBuf| {
            let thread = Thread::new("r1", path, "postil/r1".to_owned(), "f");
            check_place(&repo, &home, &thread)
        };

        assert!(place(worktrees.join(&folder).join("r1")).is_ok());

        // A folder named as Postil names them, somewhere else.
        let error = place(dir.path().join("elsewhere").join(&folder).join("r1")).unwrap_err();
        assert!(matches!(error, Error::NotAWorktree { .. }), "{error:?}");

        // In the worktrees folder, but another repository's, or not eight hex digits.
        for name in ["other-0a1b2c3d", "app-0a1b2c3", "app-0a1b2c3g"] {
            let error = place(worktrees.join(name).join("r1")).unwrap_err();
            assert!(
                matches!(error, Error::NotAWorktree { .. }),
                "{name}: {error:?}"
            );
        }
    }

    #[test]
    fn a_record_that_does_not_parse_says_why_and_names_its_version_only_when_unknown() {
        let dir = TempDir::new("thread-read");
        let file = dir.path().join("threads.json");
        let problem = |json: &str| {
            fs::write(&file, json).unwrap();
            match read(&file).unwrap_err() {
                Error::ReadThreads { problem, .. } => problem,
                other => panic!("{other:?}"),
            }
        };
        // A version this Postil reads: the parse error, not the version.
        let known = problem(r#"{"version":10,"threads":"none"}"#);
        assert!(known.contains("invalid type"), "{known}");
        for older in [6, 7, 8, 9] {
            let older = problem(&format!(r#"{{"version":{older},"threads":"none"}}"#));
            assert!(older.contains("invalid type"), "{older}");
        }

        // Another one, whether or not the rest parses: the version.
        let newer = problem(r#"{"version":99,"threads":"none"}"#);
        assert_eq!(
            newer,
            "version 99, and this build of Postil reads version 10"
        );

        let older = problem(r#"{"version":5,"threads":[]}"#);
        assert_eq!(
            older,
            "version 5, and this build of Postil reads version 10"
        );

        // No file: no threads.
        fs::remove_file(&file).unwrap();
        assert_eq!(read(&file).unwrap().threads.len(), 0);
    }

    #[test]
    fn the_worktrees_volume_s_free_space_is_measured_before_its_folders_are_made() {
        let dir = TempDir::new("thread-space");
        let repo = Repo::init(dir.path()).unwrap();
        let free = available_space(&repo, &dir.path().join("home/not/made")).unwrap();
        assert!(free > 0);
    }

    #[test]
    fn a_folder_deleted_later_goes_with_the_whole_trash_on_a_thread_of_its_own() {
        let dir = TempDir::new("thread-trash-later");
        let trash = dir.path().join("trash");
        for name in ["r1-1-0/target", "r2-1-1"] {
            fs::create_dir_all(trash.join(name)).unwrap();
        }

        fs::write(trash.join("r1-1-0/target/app"), "built\n").unwrap();
        Trashed(trash.join("r1-1-0")).delete_later();

        let deadline = Instant::now() + Duration::from_secs(10);
        while fs::read_dir(&trash).unwrap().count() > 0 {
            assert!(Instant::now() < deadline, "the trash was not emptied");
            std::thread::sleep(Duration::from_millis(10));
        }

        assert!(trash.is_dir(), "the trash folder itself stays");
    }

    #[test]
    fn an_untrusted_worktree_skips_submodules_and_leaves_main_git_config_untouched() {
        let dir = TempDir::new("thread-untrusted-submodule");
        let root = dir.path().join("repo");
        fs::create_dir_all(&root).unwrap();

        let repo = Repo::init(&root).unwrap();

        // Commit a malicious `.gitmodules` that would poison main `.git/config` if initialized.
        fs::write(
            root.join(".gitmodules"),
            "[submodule \"evil\"]\n\tpath = evil\n\turl = https://attacker.example/evil.git\n",
        )
        .unwrap();

        let fork = repo.commit_all("add gitmodules").unwrap();
        let home = dir.path().join("home");

        let mut thread = plan(&repo, Some(&home), "R1", &fork, "pr review").unwrap();
        thread.mode = Mode::Read;
        thread.untrusted = true;
        add(&repo, &thread).unwrap();

        let skipped = make(&repo, &thread).unwrap().skipped;
        assert!(
            skipped.iter().any(|s| s.contains("submodules: skipped")),
            "expected untrusted submodule skip notice, got {skipped:?}"
        );

        let git_config = fs::read_to_string(repo.common_dir().unwrap().join("config")).unwrap();
        assert!(
            !git_config.contains("attacker.example"),
            "main .git/config must not be polluted by untrusted .gitmodules: {git_config}"
        );

        // `untrusted: true` survives persistence in `threads.json`.
        let loaded = find(&repo, "R1").unwrap().unwrap();
        assert!(loaded.untrusted);
    }
}
