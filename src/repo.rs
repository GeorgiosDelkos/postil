//! Reading a repository by running the `git` binary.
//!
//! No git library is linked: the app needs a file list, a branch name, snapshots of the
//! working tree and the diffs between them, and `git` already knows the ignore rules.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::FileTypeExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use crate::error::{Error, Result};
use crate::github::closing::{Markup, defuse};
use crate::sandbox::GitFence;
use crate::sync::lock;

/// The largest file [`Repo::read`] reads, in bytes: 20 MB, the owner's choice (2026-11-23).
/// Larger files are refused rather than shown: the page holds every line of the open file,
/// and a file of hundreds of megabytes is held several times over (the text, its tokens,
/// their JSON) while the request thread works on it.
pub(crate) const MAX_READ: u64 = 20_000_000;

/// `git diff` as the page reads it (`ui/patch.js`): a unified diff with three lines of
/// context, renames shown as a removal and an addition, paths after `a/` and `b/`. The options
/// and settings fix the format whatever the engineer's git config says: prefixes (not
/// `diff.mnemonicPrefix`'s), quoting only of paths with control characters, quotes or
/// backslashes, blank context lines kept, no textconv drivers, whose text would not match
/// the files, and a submodule's move as a diff of its commit (not `diff.submodule=log`'s
/// summary, which has no diff header).
///
/// The index is only read (`diff.autoRefreshIndex=false`): a diff of the working tree would
/// else write back the stat data of each file whose time changed and text did not, under the
/// index's lock, and a `git add` or `git commit` of the engineer's or an agent's at that moment
/// fails on the lock. `--no-optional-locks` does not stop it (git 2.56). Such a file is
/// compared again at each diff, and is in none: git writes no header for a file it finds the
/// same.
const PAGE_DIFF: [&str; 15] = [
    "-c",
    "core.quotePath=false",
    "-c",
    "diff.suppressBlankEmpty=false",
    "-c",
    "diff.autoRefreshIndex=false",
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "--unified=3",
    "--submodule=short",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// The bounds of a diff read for the page ([`Repo::diff`], [`Repo::working_diff`]), in bytes.
#[derive(Debug, Clone, Copy)]
struct DiffLimits {
    /// The most patch text a reply carries: over it, files lose their hunks until it fits.
    total: u64,
    /// The largest diff of one file that keeps its hunks in a diff over `total`.
    file: u64,
    /// The most of git's output that is read: past it git is stopped, and the files it had
    /// not reached are not in the reply, which says so ([`PageDiff::cut_short`]).
    read: u64,
}

impl DiffLimits {
    /// The page's: [`MAX_READ`] in all, the limit a file opened has, and 1 MB a file, some
    /// twenty thousand changed lines, which nobody reads in the changes view. Sixteen times
    /// the whole is read to list and count the files left out: more than that would hold a
    /// page worker for as long as git takes to print gigabytes.
    const PAGE: Self = Self {
        total: MAX_READ,
        file: 1_000_000,
        read: 16 * MAX_READ,
    };
}

/// How many of a file's commits the page shows above its code.
const FILE_COMMITS: usize = 24;

/// How long the first push to a new repository may take ([`Repo::push_first`]): a long history
/// over a slow line, and the engineer's `pre-push` hook. Arbitrary.
const FIRST_PUSH_TIMEOUT: Duration = Duration::from_mins(15);

/// How long [`Repo::newest_base`] waits for the remote: without its answer a run only starts
/// from older code.
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(20);

/// A commit that touched a file ([`Repo::file_commits`]).
#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct FileCommit {
    pub(crate) id: String,
    pub(crate) author: String,
    /// When it was committed, in ISO 8601 with its offset.
    pub(crate) at: String,
    pub(crate) subject: String,
}

/// A diff as the page reads it (`ui/patch.js`), in the format [`PAGE_DIFF`] fixes and within
/// the page's bounds. Every changed file is in `patch` with its header lines (`diff --git`
/// to `+++`, or `Binary files ... differ`); the files in `too_large` have no hunks after
/// them.
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PageDiff {
    /// The unified diff. Bytes that are not UTF-8 (a change to a Latin-1 file, say) show as
    /// replacement characters, not made to fail the whole diff.
    pub(crate) patch: String,
    /// The files whose hunks were left out, in the patch's order: empty unless the whole
    /// diff is over the bound.
    pub(crate) too_large: Vec<TooLarge>,
    /// Whether the diff went on past what is read of one: the files after the last in
    /// `patch` are not in it, and that last one's counts stop where the reading did.
    pub(crate) cut_short: bool,
    /// Whether new files may be missing from it: git could not read all of the working tree, so
    /// only the changes to tracked files are in `patch` ([`Repo::working_diff`]).
    pub(crate) new_files_left_out: bool,
}

/// A file of a [`PageDiff`] whose diff is too large to show, with the line counts its hunks
/// had: the page cannot count lines it was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub(crate) struct TooLarge {
    /// Which file: its place among the patch's `diff --git` headers, from 0. Not its path,
    /// which the page reads from the header as for every other file, quoting and all.
    pub(crate) file: usize,
    /// The lines its diff added.
    pub(crate) added: u64,
    /// The lines its diff removed.
    pub(crate) removed: u64,
}

/// The branch a new linked worktree checks out ([`Repo::add_worktree`]).
// `Copy`: a small value of two borrows, passed by value (clippy's `needless_pass_by_value`).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Checkout<'a> {
    /// A new branch, started at commit `fork`.
    New { branch: &'a str, fork: &'a str },
    /// A branch that exists, checked out nowhere else.
    Existing { branch: &'a str },
    /// No branch, at commit `commit`.
    Detached { commit: &'a str },
}

/// The files of a three-way apply in which the two sides clash ([`Repo::apply_three_way`]).
#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct Clashes {
    /// Those with conflict markers.
    pub(crate) conflicts: Vec<String>,
    /// Those that take none, such as an image: the engineer's was kept.
    pub(crate) kept: Vec<String>,
}

/// What becomes of the files that differ between two commits ([`Repo::file_changes`]).
#[derive(Debug, Default)]
struct FileChanges {
    /// Those there after them.
    written: Vec<Written>,
    /// The names gone after them: files deleted, and the old names of those renamed.
    removed: HashSet<PathBuf>,
}

/// A file there after a change.
#[derive(Debug)]
struct Written {
    path: PathBuf,
    kind: FileKind,
    /// Whether no file had its name before.
    added: bool,
    /// What it was called before, when it was renamed.
    from: Option<PathBuf>,
    /// Whether its text differs from that of the file it was.
    edited: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileKind {
    Regular,
    Link,
    Submodule,
}

/// Where [`Repo::push_commit_to`] pushes on a remote: its branch, and the commit that branch
/// must hold for the push to go onto it, when that is known.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PushTarget<'a> {
    pub(crate) branch: &'a str,
    pub(crate) expected: Option<&'a str>,
}

/// A local branch's branch on a remote ([`Repo::upstream`]).
#[derive(Debug)]
pub(crate) struct Upstream {
    pub(crate) remote: String,
    /// Its name there: `develop` for a local `dev` that tracks `origin/develop`.
    pub(crate) branch: String,
}

/// What tells one version of a file from another: its time, length and inode. Time and
/// length alone miss a change of the same length within the volume's time resolution (1 or
/// 2 s on HFS+, exFAT and SMB), as a typo fixed: most editors and agents save a file by
/// renaming a new one over it, which gives it a new inode. The change time is left out: a
/// `chmod` moves it, and changes nothing a reader of the text sees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileStamp {
    modified: SystemTime,
    len: u64,
    inode: u64,
}

impl FileStamp {
    /// The stamp of a file whose metadata is `meta`; `None` when it is not a file.
    pub(crate) fn of(meta: &fs::Metadata) -> Option<Self> {
        use std::os::unix::fs::MetadataExt as _;
        meta.is_file().then_some(())?;
        Some(Self {
            modified: meta.modified().ok()?,
            len: meta.len(),
            inode: meta.ino(),
        })
    }

    /// The stamp of the file at `path`, following links; `None` when it is not a file.
    pub(crate) fn at(path: &Path) -> Option<Self> {
        Self::of(&fs::metadata(path).ok()?)
    }

    /// The file's length in bytes.
    pub(crate) fn len(&self) -> u64 {
        self.len
    }
}

/// Maximum number of immutable commit file-sets cached per [`Repo`] by [`Repo::files_at`].
const FILES_AT_CACHE_CAP: usize = 16;

/// Cached `origin` remote metadata keyed by git config [`FileStamp`].
#[derive(Debug)]
struct MemoryNameCache {
    stamp: FileStamp,
    name: Option<String>,
    host: Option<String>,
}

/// One run of a listing, which the callers that ask for it meanwhile wait for
/// ([`Shared::get`]).
#[derive(Debug)]
struct Flight<T> {
    /// What the run gave, once it ended: a failure as its message, since an [`Error`] cannot
    /// be copied for each waiter.
    done: Mutex<Option<std::result::Result<T, String>>>,
    ready: Condvar,
}

/// A slow listing whose concurrent callers share one run of it, so overlapping requests cost
/// one set of `git` processes.
#[derive(Debug)]
struct Shared<T>(Mutex<Option<Arc<Flight<T>>>>);

/// The run under way of a [`Shared`] listing, held by the caller that makes it. Dropped, it
/// ends the run for its waiters, on an unwind too: none waits for ever.
struct Leader<'a, T> {
    shared: &'a Shared<T>,
    flight: Arc<Flight<T>>,
}

impl<T: Clone> Shared<T> {
    /// No run under way.
    fn new() -> Self {
        Self(Mutex::new(None))
    }

    /// If another caller already has a run under way, waits for it and returns its result;
    /// otherwise returns `None` without starting a new run.
    fn join_if_running(&self) -> Option<Result<T>> {
        let flight = {
            let running = lock(&self.0);
            Arc::clone(running.as_ref()?)
        };
        Some(flight.wait())
    }

    /// What `list` gives: run here when no run is under way, else what the run under way
    /// gives, waited for. A waiter's failure is an [`Error::Git`] with the run's message.
    fn get(&self, list: impl FnOnce() -> Result<T>) -> Result<T> {
        let leader = {
            let mut running = lock(&self.0);
            if let Some(flight) = running.as_ref() {
                let flight = Arc::clone(flight);
                drop(running);

                return flight.wait();
            }

            let flight = Arc::new(Flight {
                done: Mutex::new(None),
                ready: Condvar::new(),
            });
            *running = Some(Arc::clone(&flight));
            Leader {
                shared: self,
                flight,
            }
        };

        let result = list();
        leader.end(|| match &result {
            Ok(listed) => Ok(listed.clone()),
            Err(error) => Err(error.to_string()),
        });

        result
    }
}

impl<T: Clone> Flight<T> {
    /// Waits for the run to end, and returns a copy of what it gave.
    fn wait(&self) -> Result<T> {
        let mut done = lock(&self.done);
        loop {
            match done.as_ref() {
                Some(Ok(listed)) => return Ok(listed.clone()),
                Some(Err(stderr)) => {
                    return Err(Error::Git {
                        command: "ls-files".to_owned(),
                        stderr: stderr.clone(),
                    });
                }
                None => {
                    done = self
                        .ready
                        .wait(done)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            }
        }
    }
}

impl<T> Leader<'_, T> {
    /// Ends the run: the next caller starts one of its own, and the callers that waited for
    /// this one get `outcome`, which is made only when there are any (a copy of a large
    /// repository's file list is not free). Does nothing for a run that ended already.
    fn end(&self, outcome: impl FnOnce() -> std::result::Result<T, String>) {
        let waited_for = {
            let mut running = lock(&self.shared.0);
            // No waiter joins from here on, so the count below is final. A later run in the
            // slot is another caller's: this is called again when the leader is dropped.
            drop(running.take_if(|flight| Arc::ptr_eq(flight, &self.flight)));
            Arc::strong_count(&self.flight) > 1
        };
        if waited_for {
            let mut done = lock(&self.flight.done);
            if done.is_none() {
                *done = Some(outcome());
            }
            self.flight.ready.notify_all();
        }
    }
}

impl<T> Drop for Leader<'_, T> {
    fn drop(&mut self) {
        self.end(|| Err("the listing was cut short".to_owned()));
    }
}

/// What [`Repo::files_and_statuses`] gives: the files, and each changed one's status code.
type FilesAndStatuses = (Vec<String>, HashMap<String, String>);

/// `files`, sorted, with each path `statuses` has as deleted that it lacks: a file removed with
/// `git rm` and a rename's source, which the index no longer holds, so the file tree shows
/// them with their `D` as it shows a file deleted only on the disk. The common case, where
/// every deleted path is already listed, adds nothing and sorts nothing.
pub(crate) fn with_staged_deletions(
    mut files: Vec<String>,
    statuses: &HashMap<String, String>,
) -> Vec<String> {
    let gone: Vec<String> = statuses
        .iter()
        .filter(|(path, code)| *code == "D" && files.binary_search(path).is_err())
        .map(|(path, _)| path.clone())
        .collect();
    if !gone.is_empty() {
        files.extend(gone);
        files.sort_unstable();
    }
    files
}

/// Cached stamps for [`Repo::snapshot`]: real index, snapshot index, and all known ignore files.
#[derive(Debug, PartialEq, Eq)]
struct SnapshotStamps {
    real_index: FileStamp,
    snapshot_index: FileStamp,
    ignore_files: Vec<(PathBuf, Option<FileStamp>)>,
}

impl SnapshotStamps {
    fn capture(real_index: &Path, snapshot_index: &Path, paths: Vec<PathBuf>) -> Option<Self> {
        Some(Self {
            real_index: FileStamp::at(real_index)?,
            snapshot_index: FileStamp::at(snapshot_index)?,
            ignore_files: paths
                .into_iter()
                .map(|path| {
                    let stamp = FileStamp::at(&path);
                    (path, stamp)
                })
                .collect(),
        })
    }

    fn matches(&self, real_index: &Path, snapshot_index: &Path) -> bool {
        FileStamp::at(real_index).as_ref() == Some(&self.real_index)
            && FileStamp::at(snapshot_index).as_ref() == Some(&self.snapshot_index)
            && self
                .ignore_files
                .iter()
                .all(|(path, stamp)| FileStamp::at(path) == *stamp)
    }

    fn paths(&self) -> Vec<PathBuf> {
        self.ignore_files.iter().map(|(p, _)| p.clone()).collect()
    }
}

/// Outcome of comparing tracked-ignored paths between the real and snapshot indexes.
#[derive(Debug, Clone, Copy)]
struct IgnoredCheck {
    /// At least one differing tracked-ignored path currently exists on disk and requires
    /// re-copying the real index.
    must_copy: bool,
    /// The two indexes differ on tracked-ignored paths (even if currently absent on disk), so
    /// [`SnapshotStamps`] must not be cached across snapshots.
    any_mismatch: bool,
}

/// Normalizes a path whose leaf (or tail) may no longer exist by canonicalizing its nearest
/// existing ancestor and re-appending the remaining lexical components (collapsing `.` and `..`).
fn normalize_missing_path(path: &Path) -> PathBuf {
    use std::path::Component;

    // Collapse `.` and `..` lexically first so relative `gitdir` paths (e.g. `../../wt/.git`)
    // resolve against their parent before walking ancestors.
    let mut normalized = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(comp);
                }
            }
            other => normalized.push(other),
        }
    }

    let mut tail = Vec::new();
    let mut probe = normalized.as_path();

    loop {
        if let Ok(canon) = fs::canonicalize(probe) {
            let mut out = canon;
            out.extend(tail.into_iter().rev());

            return out;
        }

        let Some(name) = probe.file_name() else {
            return normalized;
        };
        tail.push(name.to_os_string());
        let Some(parent) = probe.parent() else {
            return normalized;
        };
        probe = parent;
    }
}

/// How a merge Postil started in a thread's worktree stands ([`Repo::merge_no_commit`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MergeStart {
    /// The branch has the commit already: nothing was started.
    UpToDate,
    /// Every change merged with no conflict; the merge waits to be committed.
    Clean,
    /// The merge stopped on these paths, which are unmerged in the index.
    Conflicts(Vec<String>),
}

/// A git working tree on disk.
#[derive(Debug)]
pub(crate) struct Repo {
    /// The top-level directory of the working tree.
    root: PathBuf,
    /// This working tree's git directory: `.git`, or `.git/worktrees/<name>` for a linked
    /// worktree, so each worktree keeps its own notes.
    git_dir: PathBuf,
    /// What every `git` of this working tree runs inside, when it is an untrusted thread's
    /// ([`Repo::fence_in`]).
    fence: Option<GitFence>,
    /// Held while a snapshot writes its index ([`Repo::snapshot`]): a run's snapshot and the
    /// changes view's may come at once.
    snapshotting: Mutex<()>,
    /// Cached `FileStamp`s of `real_index`, `snapshot_index`, and ignore files seen when
    /// [`Repo::ignored_differ`] was known clean, letting consecutive snapshots skip spawning two
    /// `git ls-files` processes when none of those files changed.
    snapshot_stamps: Mutex<Option<SnapshotStamps>>,
    /// Cached `origin` remote name and host, keyed by the git config's [`FileStamp`].
    memory_name_cache: Mutex<Option<MemoryNameCache>>,
    /// Coalesces concurrent [`Repo::files`] calls (e.g. `GET /api/repo`, `GET /api/analysis`,
    /// and `Definitions` on open/focus) into a single pair of `git ls-files` spawns.
    files_in_flight: Shared<Vec<String>>,
    /// Coalesces concurrent [`Repo::files_and_statuses`] calls (`GET /api/repo`) into a single
    /// `ls-files` + `git status` pair.
    files_and_statuses_in_flight: Shared<FilesAndStatuses>,
    /// Bounded LRU cache of immutable commit tree file sets returned by [`Repo::files_at`].
    files_at_cache: Mutex<Vec<(String, Arc<HashSet<String>>)>>,
    /// The git directory every worktree of this repository shares (`git rev-parse
    /// --git-common-dir`), absolute, asked once: it does not change for a working tree.
    common_dir: std::sync::OnceLock<PathBuf>,
    /// Canonicalized `git_dir` cached on first `Ok` for [`Repo::is_git_files`].
    canonical_git_dir: std::sync::OnceLock<PathBuf>,
    /// Canonicalized `common_dir` cached on first `Ok` for [`Repo::is_git_files`].
    canonical_common_dir: std::sync::OnceLock<PathBuf>,
    /// How many times a copy of the real index was started, for tests: git
    /// replaces the index file on every write, so nothing on disk tells a copy apart.
    #[cfg(test)]
    copies: AtomicU64,
}

/// Maximum number of matches returned by [`Repo::grep`].
const MAX_SEARCH_MATCHES: usize = 200;

/// How many new files one `git grep` is given by name. A path is at most 1024 bytes on macOS and
/// a command line 1 MB, so this many always fit, with the environment beside them.
const MAX_GREP_PATHS: usize = 500;

/// Whether `git grep`'s fatal error is about the query typed: a regular expression it cannot
/// read (the system's regex library, or PCRE's "command line, '…'") or a path it refuses,
/// rather than the repository (a corrupt or locked index, a missing object).
fn names_the_query(stderr: &str) -> bool {
    const ABOUT_THE_QUERY: [&str; 13] = [
        "command line",
        "expression",
        "repetition",
        "bracket",
        "parenthes",
        "backslash",
        "character class",
        "collat",
        "pattern",
        "regex",
        "unmatched",
        "pathspec",
        // A path filter that climbs out: "'../x' is outside repository at …".
        "outside repository",
    ];

    // Only git's last fatal line, the one that ended it: the warnings before it, and the paths
    // a message about the repository names, can hold any of these words.
    let Some(fatal) = stderr.lines().rev().find(|line| line.starts_with("fatal:")) else {
        return false;
    };
    let said = fatal.to_ascii_lowercase();

    ABOUT_THE_QUERY.iter().any(|word| said.contains(word))
}

/// One match returned by [`Repo::grep`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SearchMatch {
    pub(crate) path: String,
    pub(crate) line: u64,
    pub(crate) column: u64,
    pub(crate) text: String,
}

/// The ignored folders below the top of a working tree that [`Repo::ignored_folders`] lists:
/// what a build or an install makes again, and what a thread's builds and tests need, such as
/// the page tests' `tests/e2e/node_modules`. Any other nested ignored folder is left out: a
/// repository can hold hundreds (`__pycache__` in every Python package), each a `git` call and
/// a clone at every send, and one an agent filled (downloaded fixtures) is not build output to
/// free.
pub(crate) const NESTED_BUILD_FOLDERS: [&str; 2] = ["node_modules", "target"];

impl Repo {
    /// Finds the working tree that contains `dir`.
    ///
    /// # Errors
    ///
    /// [`Error::NotAFolder`] when `dir` is not a directory, [`Error::NotARepository`] when it
    /// is not inside a working tree ([`Error::TooBroad`] when it is also the home folder or
    /// the root), and the git errors otherwise.
    pub(crate) fn open(dir: &Path) -> Result<Self> {
        // Only a path that is missing or not a directory is "not a folder". Any other
        // failure (no permission to look) is left to git, whose message says what it is.
        let not_a_folder = match fs::metadata(dir) {
            Ok(metadata) => !metadata.is_dir(),
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        };
        if not_a_folder {
            return Err(Error::NotAFolder {
                path: dir.to_owned(),
            });
        }

        // One `git rev-parse` call for both paths in the common case (no embedded newlines);
        // fall back to two separate calls if the output does not have exactly two newlines.
        let (root, git_dir) = match rev_parse_root_and_git_dir(dir) {
            Ok(pair) => pair,
            // `git` runs in the C locale (see `git`), so this message is stable. A folder
            // that has a `.git` of its own is a broken repository (a linked worktree whose
            // git directory is gone, say), not a plain folder: `git init` there would be
            // wrong, so git's own error stands.
            Err(Error::Git { stderr, .. })
                if stderr.contains("not a git repository") && !dir.join(".git").exists() =>
            {
                let path = dir.to_owned();

                // Offering `git init` for these would put every folder below them in one
                // repository, and listing its files would walk the whole disk.
                return Err(if is_home_or_root(dir) {
                    Error::TooBroad { path }
                } else {
                    Error::NotARepository { path }
                });
            }
            Err(error) => return Err(error),
        };

        Ok(Self {
            root,
            git_dir,
            fence: None,
            snapshotting: Mutex::new(()),
            snapshot_stamps: Mutex::new(None),
            memory_name_cache: Mutex::new(None),
            files_in_flight: Shared::new(),
            files_and_statuses_in_flight: Shared::new(),
            files_at_cache: Mutex::new(Vec::new()),
            common_dir: std::sync::OnceLock::new(),
            canonical_git_dir: std::sync::OnceLock::new(),
            canonical_common_dir: std::sync::OnceLock::new(),
            #[cfg(test)]
            copies: AtomicU64::new(0),
        })
    }

    /// Opens the working tree that contains `dir`, and when there is none, makes `dir` a new
    /// git repository (`git init`) first. So it never makes a repository inside another one,
    /// whatever the caller checked before, and it never makes the home folder or the root
    /// one, which [`Repo::open`] refuses as [`Error::TooBroad`].
    ///
    /// # Errors
    ///
    /// As [`Repo::open`] except [`Error::NotARepository`], and the git error when `git init`
    /// fails.
    pub(crate) fn init(dir: &Path) -> Result<Self> {
        match Self::open(dir) {
            Err(Error::NotARepository { .. }) => {
                git(dir, &["init", "--quiet"])?;
                Self::open(dir)
            }
            opened => opened,
        }
    }

    /// Makes the first commit of a repository that has none, for agents to branch from. The
    /// commit is empty, and neither the index nor a file is touched: which files belong in git,
    /// and which hold a secret, is the engineer's to say. Does nothing when `HEAD` already names
    /// a commit. A remote is asked first whether it has branches, with the login shell's
    /// `search_path`, for [`UPSTREAM_TIMEOUT`] at most: one never fetched is not seen here.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when another branch has commits, here or on the remote, whose
    /// history this one would not share, or the remote does not say; and the git errors, such
    /// as a missing `user.name`.
    pub(crate) fn make_first_commit(&self, search_path: &OsStr) -> Result<()> {
        if self.head()?.is_some() {
            return Ok(());
        }

        let others = git(
            self.place(),
            &["for-each-ref", "--count=1", "refs/heads", "refs/remotes"],
        )?;
        if !others.trim().is_empty() {
            return Err(Error::BadRequest(
                "the branch checked out has no commit, but another branch has: check that one \
                 out, or commit here yourself"
                    .to_owned(),
            ));
        }

        if let Some(remote) = self.default_remote()? {
            let is_empty = self
                .remote_is_empty(&remote, search_path)
                .map_err(|error| {
                    Error::BadRequest(format!(
                        "cannot tell whether {remote} has commits already, which a first commit \
                     here would not share ({error}): try again, or commit here yourself"
                    ))
                })?;
            if !is_empty {
                return Err(Error::BadRequest(format!(
                    "{remote} has commits that are not here yet: pull them first"
                )));
            }
        }

        // Not `git commit --allow-empty`, which would commit what is staged. The tree is written:
        // git knows the empty one without it, but `git fsck` would report it missing.
        let tree = git(
            self.place(),
            &["hash-object", "-w", "-t", "tree", "/dev/null"],
        )?;
        let commit = git(
            self.place(),
            &[
                "-c",
                "commit.gpgSign=false",
                "commit-tree",
                tree.trim(),
                "-m",
                "Initial commit",
            ],
        )?;

        // The empty old value: refused when a commit was made meanwhile.
        git(
            self.place(),
            &without_hooks(&["update-ref", "HEAD", commit.trim(), ""]),
        )?;

        Ok(())
    }

    /// The top-level directory of the working tree.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    /// Where this working tree's notes are stored. Inside the git directory, so the file is
    /// never committed and needs no `.gitignore` entry.
    pub(crate) fn review_file(&self) -> PathBuf {
        self.postil_dir().join("review.json")
    }

    /// Where this working tree's open folders are kept (`folders.rs`): beside the review file.
    pub(crate) fn folders_file(&self) -> PathBuf {
        self.postil_dir().join("folders.json")
    }

    /// Where this working tree's analysis is kept (`analysis.rs`): beside the review file, for
    /// the same reason.
    pub(crate) fn analysis_file(&self) -> PathBuf {
        self.postil_dir().join("analysis.json")
    }

    /// Where this working tree's run logs are stored (`run/log.rs`): beside the review file, for
    /// the same reason.
    pub(crate) fn runs_dir(&self) -> PathBuf {
        self.postil_dir().join("runs")
    }

    /// Where this working tree's lane pipelines are stored (`run/pipeline.rs`).
    pub(crate) fn pipelines_file(&self) -> PathBuf {
        self.postil_dir().join("pipelines.json")
    }

    /// The directory that holds every file Postil keeps for this working tree.
    pub(crate) fn postil_dir(&self) -> PathBuf {
        self.git_dir.join("postil")
    }

    /// Where [`Repo::snapshot`] keeps its index and the copies it renames into place: a
    /// directory of their own, so once it exists a `postil/` that cannot be written (where the
    /// review file is) does not stop snapshots.
    fn snapshot_dir(&self) -> PathBuf {
        self.postil_dir().join("snapshot")
    }

    /// The directory name of the working tree, for display.
    pub(crate) fn name(&self) -> String {
        self.root.file_name().map_or_else(
            || self.root.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    }

    /// The name hippius-mem gives this repository's notes: the last segment of its `origin`
    /// remote, as [`memory_repo_name`] reads it. `None` with no `origin`, or one it cannot
    /// read, when hippius-mem binds no repository either. Cached by git config [`FileStamp`].
    pub(crate) fn memory_name(&self) -> Option<String> {
        self.origin_info().0
    }

    /// Hostname of the `origin` remote URL (e.g. `github.com`), cached by git config
    /// [`FileStamp`].
    pub(crate) fn origin_host(&self) -> Option<String> {
        self.origin_info().1
    }

    /// The host of every remote's URL, `origin`'s among them, in git config order: what `gh`
    /// chooses the repository to list from when no default is set. Empty with no remote.
    pub(crate) fn remote_hosts(&self) -> Vec<String> {
        // Fails, exiting 1, when no key matches.
        let Ok(out) = git(
            self.place(),
            &["config", "--get-regexp", r"^remote\..*\.url$"],
        ) else {
            return Vec::new();
        };
        out.lines()
            .filter_map(|line| line.split_once(' '))
            .filter_map(|(_, url)| crate::github::remote_url_host(url).map(str::to_owned))
            .collect()
    }

    /// Whether the repository has no remote at all: a new one, on this machine only. The config
    /// is asked for its remotes only without an `origin`, whose name is cached
    /// ([`Repo::memory_name`]), as the page reads this on every refresh.
    ///
    /// # Errors
    ///
    /// The git error when the remotes cannot be listed.
    pub(crate) fn has_no_remote(&self) -> Result<bool> {
        if self.memory_name().is_some() {
            return Ok(false);
        }

        Ok(git(self.place(), &["remote"])?.trim().is_empty())
    }

    /// The main checkout of this repository, itself unless this is a linked worktree. `None`
    /// when it has none whose `.git` folder is its git directory (a bare repository's worktree,
    /// a submodule, `--separate-git-dir`): `gh repo create --source` takes no other folder.
    pub(crate) fn main_checkout(&self) -> Option<PathBuf> {
        let git_dir = self.shared_git_dir()?;
        (git_dir.file_name()? == ".git").then(|| git_dir.parent().map(Path::to_path_buf))?
    }

    /// The git directory every worktree of this repository shares, as the file system names
    /// it (symbolic links resolved), read from files without asking git: equal for a clone
    /// and each of its linked worktrees. `None` when it cannot be resolved.
    pub(crate) fn shared_git_dir(&self) -> Option<PathBuf> {
        fs::canonicalize(self.common_dir_from_files()).ok()
    }

    fn origin_info(&self) -> (Option<String>, Option<String>) {
        let config_path = self.config_file_path();
        let stamp = FileStamp::at(&config_path);
        if let Some(stamp) = stamp {
            let guard = lock(&self.memory_name_cache);
            if let Some(cached) = guard.as_ref()
                && cached.stamp == stamp
            {
                return (cached.name.clone(), cached.host.clone());
            }
        }

        // Fails when there is no `origin`: no name then, as for hippius-mem.
        let url = git(self.place(), &["remote", "get-url", "origin"]).ok();
        let name = url
            .as_deref()
            .and_then(|u| memory_repo_name(u).map(str::to_owned));
        let host = url
            .as_deref()
            .and_then(|u| crate::github::remote_url_host(u).map(str::to_owned));

        if let Some(stamp) = stamp {
            *lock(&self.memory_name_cache) = Some(MemoryNameCache {
                stamp,
                name: name.clone(),
                host: host.clone(),
            });
        }

        (name, host)
    }

    /// Resolves the repository's `config` file (following `commondir` in a linked worktree).
    fn config_file_path(&self) -> PathBuf {
        self.common_dir_from_files().join("config")
    }

    /// The git directory every worktree shares, read from this one's `commondir` file (a linked
    /// worktree's), without asking git: this git directory itself when there is none.
    fn common_dir_from_files(&self) -> PathBuf {
        if let Ok(rel) = fs::read_to_string(self.git_dir.join("commondir")) {
            let trimmed = rel.trim();
            if !trimmed.is_empty() {
                return self.git_dir.join(trimmed);
            }
        }
        self.git_dir.clone()
    }

    /// The checked-out branch, or an empty string when `HEAD` is detached.
    /// Reads `.git/HEAD` directly in the common case, falling back to `git branch --show-current`.
    pub(crate) fn branch(&self) -> Result<String> {
        if let Ok(head) = fs::read_to_string(self.git_dir.join("HEAD")) {
            let trimmed = head.trim();
            if let Some(branch) = trimmed.strip_prefix("ref: refs/heads/")
                && branch != ".invalid"
                && !branch.contains('\n')
            {
                return Ok(branch.to_owned());
            }
            if (trimmed.len() == 40 || trimmed.len() == 64)
                && trimmed.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Ok(String::new());
            }
        }
        let branch = git(self.place(), &["branch", "--show-current"])?;
        Ok(branch.trim_end().to_owned())
    }

    /// Every tracked file and every untracked file that is not ignored, sorted, relative to
    /// the root. Repositories inside the working tree are left out, a submodule as well as an
    /// untracked one: they are directories, not files to open, and their files are not this
    /// repository's. So are tracked files git keeps off the disk, those outside a sparse
    /// checkout.
    ///
    /// Concurrent callers share a single in-flight pair of `git ls-files` calls, and also piggyback
    /// on an in-flight [`Repo::files_and_statuses`] call so project open does not spawn 4 git
    /// processes at once.
    pub(crate) fn files(&self) -> Result<Vec<String>> {
        if let Some(Ok((files, _))) = self.files_and_statuses_in_flight.join_if_running() {
            return Ok(files);
        }
        self.files_in_flight.get(|| self.files_uncached())
    }

    fn files_uncached(&self) -> Result<Vec<String>> {
        let untracked_args = ["ls-files", "-z", "--others", "--exclude-standard"];
        let (tracked, untracked) = both(
            || git(self.place(), &TRACKED_ARGS),
            || git(self.place(), &untracked_args),
        );
        let tracked = tracked?;
        let untracked = untracked?;
        let mut files = parse_tracked_files(&self.root, &tracked)?;

        // git lists an untracked repository as its directory, with a trailing slash.
        files.extend(
            untracked
                .split_terminator('\0')
                .filter(|path| !path.ends_with('/'))
                .map(str::to_owned),
        );
        files.sort_unstable();
        // During a merge conflict git lists a conflicted path once per stage.
        files.dedup();

        Ok(files)
    }

    /// Lists files and working-tree git statuses together in one pair of parallel `git` calls
    /// (`ls-files --stage -t` + `status --porcelain=v1 -z --untracked-files=all
    /// --ignore-submodules=all`), coalescing concurrent callers so overlapping `GET /api/repo`
    /// refreshes share one pair of subprocesses.
    pub(crate) fn files_and_statuses(&self) -> Result<FilesAndStatuses> {
        self.files_and_statuses_in_flight
            .get(|| self.files_and_statuses_uncached())
    }

    fn files_and_statuses_uncached(&self) -> Result<FilesAndStatuses> {
        let status_args = [
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=all",
        ];

        let (tracked, status_raw) = both(
            || git(self.place(), &TRACKED_ARGS),
            || git(self.place(), &status_args),
        );
        let tracked = tracked?;
        let Ok(raw) = status_raw else {
            // Never call `self.files()` here: it calls `join_if_running()` on
            // `files_and_statuses_in_flight`, which would deadlock waiting on this call.
            return Ok((
                self.files_in_flight.get(|| self.files_uncached())?,
                HashMap::new(),
            ));
        };

        let mut files = parse_tracked_files(&self.root, &tracked)?;
        let mut map = HashMap::new();
        for (xy, path, source) in status_entries(&raw) {
            if path.is_empty() {
                continue;
            }

            // The page's diff shows a rename as a deletion and an addition (`PAGE_DIFF`), so
            // the name the file left has a status too, deleted, as a file removed with
            // `git rm` has: the two count the same files.
            if let Some(source) = source.filter(|_| xy.contains('R')) {
                map.entry(source.to_owned())
                    .or_insert_with(|| "D".to_owned());
            }

            if xy == "??" {
                // git lists an untracked repository as its directory, with a trailing slash.
                if path.ends_with('/') {
                    continue;
                }
                files.push(path.to_owned());
            }
            map.insert(path.to_owned(), status_code(xy).to_owned());
        }

        files.sort_unstable();
        files.dedup();

        Ok((files, map))
    }

    /// The files commit `commit` holds, relative to the root, submodules left out as
    /// [`Repo::files`] leaves them out. Reads the commit's tree, not the disk.
    /// Cached per commit id since git commit trees are immutable.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `commit` is not a hexadecimal object id,
    /// [`Error::NoSuchCommit`] when the repository has no such commit or tree, and the git error.
    pub(crate) fn files_at(&self, commit: &str) -> Result<Arc<HashSet<String>>> {
        check_object_id("commit", commit)?;

        {
            let mut cache = lock(&self.files_at_cache);
            if let Some(pos) = cache.iter().position(|(id, _)| id == commit) {
                let entry = cache.remove(pos);
                let set = Arc::clone(&entry.1);
                cache.push(entry);

                return Ok(set);
            }
        }

        let listed = git(
            self.place(),
            &["ls-tree", "-r", "-z", "--full-tree", commit],
        )
        .map_err(|error| {
            // Asked only once listing failed: a commit gone (a history rewritten, or one
            // pruned) is the caller's to report as missing, not a git failure. Only git's
            // own answer that it has no such object says so: one that could not be asked
            // (git did not start), or a repository git cannot read (its `.git` deleted, its
            // objects unreadable), keeps the listing's error.
            let present = git(
                self.place(),
                &["cat-file", "-e", &format!("{commit}^{{tree}}")],
            );
            if matches!(&present, Err(Error::Git { stderr, .. })
                    if stderr.contains("Not a valid object name"))
            {
                Error::NoSuchCommit {
                    commit: commit.to_owned(),
                }
            } else {
                error
            }
        })?;
        // `<mode> <type> <object>\t<path>`. A submodule is mode 160000, a gitlink.
        let set: Arc<HashSet<String>> = Arc::new(
            listed
                .split_terminator('\0')
                .filter_map(|entry| entry.split_once('\t'))
                .filter(|(fields, _)| !fields.starts_with("160000"))
                .map(|(_, path)| path.to_owned())
                .collect(),
        );

        {
            let mut cache = lock(&self.files_at_cache);
            if let Some(pos) = cache.iter().position(|(id, _)| id == commit) {
                cache.remove(pos);
            } else if cache.len() >= FILES_AT_CACHE_CAP {
                cache.remove(0);
            }
            cache.push((commit.to_owned(), Arc::clone(&set)));
        }

        Ok(set)
    }

    /// Takes a snapshot of the working tree, every tracked file and every untracked file that
    /// is not ignored, as a git tree, and returns its id. Postil takes one before a run and one
    /// after it, and the changes view shows the diff between them (docs/design.md, "The
    /// changes view").
    ///
    /// The tree is written through an index of Postil's own, `<git dir>/postil/snapshot/index`,
    /// so the engineer's index, branch and stash are left as they are. It is kept between
    /// snapshots, so git hashes again only the files whose stat data changed since the last
    /// one, untracked files included. It starts from a copy of the real index, and again
    /// whenever the two track different ignored files (one force-added, or one taken out of
    /// git and added to `.gitignore`), which `git add --all` cannot reconcile; each copy
    /// hashes the untracked files in full once. A snapshot index git cannot read is copied
    /// again at once; one that fails `git add` or `write-tree`, other than on another
    /// snapshot's lock on it, is removed, so the next snapshot starts afresh. `git add` runs
    /// the repository's clean filters (git-lfs copies a changed file into `.git/lfs`). The
    /// tree and its blobs are objects no ref holds, so `git gc` may prune them once they are
    /// older than its prune period (two weeks by default).
    ///
    /// # Errors
    ///
    /// [`Error::CopyIndex`] when the real index cannot be copied, and the git errors, such as
    /// another window's snapshot holding git's lock on the index.
    pub(crate) fn snapshot(&self) -> Result<String> {
        let _writing = lock(&self.snapshotting);
        let index = self.snapshot_dir().join("index");
        let real_index = self.git_dir.join("index");
        let prev_stamp_and_paths = lock(&self.snapshot_stamps)
            .as_ref()
            .filter(|cached| cached.matches(&real_index, &index))
            .map(|cached| (cached.snapshot_index, cached.paths()));
        let stamps_unchanged = prev_stamp_and_paths.is_some();
        let mut can_cache = true;
        if !index.exists() {
            *lock(&self.snapshot_stamps) = None;
            self.copy_index(&index)?;
        } else if !stamps_unchanged {
            let check = self.ignored_differ(&index);
            if check.must_copy {
                *lock(&self.snapshot_stamps) = None;
                self.copy_index(&index)?;
            } else if check.any_mismatch {
                // Keep checking next time in case a deleted tracked-ignored file is recreated.
                can_cache = false;
            }
        }

        // `--sparse`: a file written outside a sparse checkout's patterns is the run's work
        // too, which git otherwise refuses to add. No hook runs (`post-index-change`): this
        // index is Postil's, not the engineer's.
        let add = without_hooks(&["add", "--all", "--sparse"]);
        let mut tree = run_git(self.place(), Some(&index), &add)
            .and_then(|_| run_git(self.place(), Some(&index), &["write-tree"]));

        // If `git add` changed the snapshot index while we skipped `ignored_differ`, check
        // whether a new nested `.gitignore` appeared that makes an already-snapshotted path
        // newly ignored; if so, rebuild once from the real index.
        let mut fresh_ignore_paths: Option<Vec<PathBuf>> = None;
        if tree.is_ok()
            && let Some((prev_snapshot_stamp, prev_paths)) = &prev_stamp_and_paths
            && FileStamp::at(&index).as_ref() != Some(prev_snapshot_stamp)
        {
            let now_paths = self.snapshot_ignore_paths();
            if &now_paths != prev_paths && self.ignored_differ(&index).must_copy {
                *lock(&self.snapshot_stamps) = None;
                self.copy_index(&index)?;
                tree = run_git(self.place(), Some(&index), &add)
                    .and_then(|_| run_git(self.place(), Some(&index), &["write-tree"]));
            }
            fresh_ignore_paths = Some(now_paths);
        }

        // An index git cannot use would fail every later snapshot too. One another window's
        // snapshot holds git's lock on is not that: copied again, every untracked file would be
        // hashed again in full.
        let unusable = matches!(
            &tree,
            Err(Error::Git { stderr, .. }) if !stderr.contains("index.lock")
        );
        if unusable {
            *lock(&self.snapshot_stamps) = None;
            drop(fs::remove_file(&index));
        } else if tree.is_ok() {
            if can_cache {
                let ignore_paths = fresh_ignore_paths.unwrap_or_else(|| {
                    prev_stamp_and_paths
                        .map_or_else(|| self.snapshot_ignore_paths(), |(_, paths)| paths)
                });
                *lock(&self.snapshot_stamps) =
                    SnapshotStamps::capture(&real_index, &index, ignore_paths);
            } else {
                *lock(&self.snapshot_stamps) = None;
            }
        }

        Ok(tree?.trim_end().to_owned())
    }

    /// Ignore-rule files whose changes could make an already-snapshotted path newly ignored:
    /// root `.gitignore`, `<common_dir>/info/exclude`, and any tracked/untracked nested
    /// `.gitignore` files in the repository.
    fn snapshot_ignore_paths(&self) -> Vec<PathBuf> {
        let common = self.common_dir().unwrap_or(&self.git_dir);
        let mut paths = vec![
            self.root.join(".gitignore"),
            common.join("info").join("exclude"),
        ];

        if let Ok(out) = git(
            self.place(),
            &[
                "ls-files",
                "-z",
                "--cached",
                "--others",
                "--exclude-standard",
                "--",
                ":(glob)**/.gitignore",
            ],
        ) {
            for rel in out.split_terminator('\0') {
                if !rel.is_empty() && rel != ".gitignore" {
                    paths.push(self.root.join(rel));
                }
            }
        }

        paths
    }

    /// Copies the real index to `index`, through a file of its own renamed into place: a copy
    /// cut short, or one made at the same moment by another window or another `Repo` of this
    /// working tree, never leaves a torn index where git reads it.
    fn copy_index(&self, index: &Path) -> Result<()> {
        // A unique name only: nothing is ordered by it.
        static COPIES: AtomicU64 = AtomicU64::new(0);

        let real = self.git_dir.join("index");
        // Beside `index`, so the rename into place stays within one directory.
        let copy = index.with_file_name(format!(
            "{}.{}.copy",
            std::process::id(),
            COPIES.fetch_add(1, Ordering::Relaxed)
        ));

        #[cfg(test)]
        self.copies.fetch_add(1, Ordering::Relaxed);

        // Made even when there is no index to copy: git then writes ours there from nothing.
        let dir = index
            .parent()
            .expect("the snapshot index is a file in snapshot_dir()");
        if let Err(source) = fs::create_dir_all(dir) {
            return Err(Error::CopyIndex {
                from: real,
                to: index.to_owned(),
                source,
            });
        }

        let copied = match fs::copy(&real, &copy) {
            // A repository with nothing staged yet has no index: git starts an empty one.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            copied => copied.and_then(|_| fs::rename(&copy, index)),
        };

        copied.map_err(|source| {
            drop(fs::remove_file(&copy));
            Error::CopyIndex {
                from: real,
                to: index.to_owned(),
                source,
            }
        })
    }

    /// Whether the snapshot index `index` must start again from the real one: the files that
    /// are tracked, ignored and still on disk differ between them. `git add --all` never adds
    /// an ignored file (one force-added since the copy), and goes on updating one an index
    /// already has (one taken out of git and ignored). A deleted file is left out: `git add
    /// --all` drops it from ours, while the real index keeps it until the deletion is staged,
    /// so counting it would copy the index again on every snapshot. An index git cannot read
    /// must start again too.
    fn ignored_differ(&self, index: &Path) -> IgnoredCheck {
        let args = [
            "ls-files",
            "-z",
            "--cached",
            "--ignored",
            "--exclude-standard",
        ];
        let listed = both(
            || run_git(self.place(), Some(index), &args),
            || git(self.place(), &args),
        );
        match listed {
            (Ok(ours), Ok(real)) => {
                // Fast path: raw outputs match (most commonly both empty), no HashSet needed.
                if ours == real {
                    return IgnoredCheck {
                        must_copy: false,
                        any_mismatch: false,
                    };
                }

                // During a merge conflict a path is listed once per stage.
                let ours: HashSet<&str> = ours.split_terminator('\0').collect();
                let real: HashSet<&str> = real.split_terminator('\0').collect();
                let must_copy = ours
                    .symmetric_difference(&real)
                    .any(|path| self.root.join(path).symlink_metadata().is_ok());

                IgnoredCheck {
                    must_copy,
                    any_mismatch: true,
                }
            }
            // The real index unreadable: the copy then says why.
            _ => IgnoredCheck {
                must_copy: true,
                any_mismatch: true,
            },
        }
    }

    /// The changes from snapshot `before` to snapshot `after` ([`Repo::snapshot`]), as the
    /// page reads them ([`PageDiff`]).
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when an id is not a hexadecimal object id (they come from run
    /// logs, which a hand edit can change), and the git errors, such as a snapshot that
    /// `git gc` pruned.
    pub(crate) fn diff(&self, before: &str, after: &str) -> Result<PageDiff> {
        check_object_id("snapshot", before)?;
        check_object_id("snapshot", after)?;
        // `--`: a file named like an id (a short one, from a hand-edited log) is no path.
        page_diff(self.place(), &[before, after, "--"], DiffLimits::PAGE)
    }

    /// The commit `HEAD` names, or `None` in a repository with no commit yet.
    ///
    /// # Errors
    ///
    /// The git errors other than an unborn `HEAD`.
    pub(crate) fn head(&self) -> Result<Option<String>> {
        if let Some(id) = self.head_from_files() {
            return Ok(Some(id));
        }
        // An unborn `HEAD` names nothing.
        self.ref_commit("HEAD")
    }

    /// Up to `limit` recent commit summaries from `HEAD` (`<short-sha> <YYYY-MM-DD> <subject>`),
    /// returning an empty list in an unborn or unreadable repository.
    pub(crate) fn recent_commits(&self, limit: usize) -> Vec<String> {
        if limit == 0 {
            return Vec::new();
        }

        let max = limit.to_string();
        let Ok(out) = git(
            self.place(),
            &[
                "log",
                "-n",
                &max,
                "--date=short",
                "--format=%h %ad %s",
                "HEAD",
            ],
        ) else {
            return Vec::new();
        };

        out.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    }

    /// Fast path for [`Self::head`]: resolves a loose ref or detached commit OID directly from
    /// `.git/HEAD` without spawning a `git` subprocess. Returns `None` for packed refs or unborn
    /// branches so the caller falls back to `git rev-parse`.
    fn head_from_files(&self) -> Option<String> {
        let head = fs::read_to_string(self.git_dir.join("HEAD")).ok()?;
        let trimmed = head.trim();
        let candidate = if let Some(rest) = trimmed.strip_prefix("ref:") {
            let ref_name = rest.trim();
            if ref_name.is_empty() || ref_name.starts_with('/') || ref_name.contains("..") {
                return None;
            }

            // A branch is shared by every worktree, so a linked worktree's (a thread's, where
            // each commit asks for `HEAD`) is in the common git dir, not its own.
            let refs = if ref_name.starts_with("refs/heads/") {
                self.common_dir_from_files()
            } else {
                self.git_dir.clone()
            };
            let loose = fs::read_to_string(refs.join(ref_name)).ok()?;
            loose.trim().to_owned()
        } else {
            trimmed.to_owned()
        };

        (matches!(candidate.len(), 40 | 64)
            && candidate
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')))
        .then_some(candidate)
    }

    /// Makes a linked worktree at `path`, on the branch `checkout` names, and locks it
    /// (`git worktree lock`), so `git worktree remove` and `prune` leave it alone. Checks
    /// every file out, running the repository's smudge filters, so it takes as long as a
    /// checkout. Leaves this working tree's files, index and branch alone.
    ///
    /// One add at a time per repository, across windows: each reads every other worktree's
    /// record, and one being added beside it has its `commondir` file there empty for a moment,
    /// which git fails on ("failed to read .../commondir"). A retry would not do: the failed
    /// add may have made its new branch already.
    ///
    /// # Errors
    ///
    /// The git error, such as a new branch whose name exists already, an existing branch that
    /// is gone or checked out elsewhere, or `path` that exists and is not empty;
    /// [`Error::WriteWorktree`] when the lock file in the common git dir cannot be made.
    pub(crate) fn add_worktree(&self, path: &Path, checkout: Checkout<'_>) -> Result<()> {
        self.add_worktree_inner(path, checkout, false)
    }

    /// Like [`Repo::add_worktree`], disabling LFS smudge filters for untrusted pull-request
    /// checkouts so attacker `.gitattributes` / `.lfsconfig` cannot execute or fetch via global
    /// git-lfs filters outside the sandbox.
    ///
    /// # Errors
    ///
    /// As [`Repo::add_worktree`].
    pub(crate) fn add_worktree_untrusted(&self, path: &Path, checkout: Checkout<'_>) -> Result<()> {
        self.add_worktree_inner(path, checkout, true)
    }

    fn add_worktree_inner(
        &self,
        path: &Path,
        checkout: Checkout<'_>,
        untrusted: bool,
    ) -> Result<()> {
        let lock_path = self.common_dir()?.join("postil").join("worktree-add.lock");
        let lock_error = |source| Error::WriteWorktree {
            path: lock_path.clone(),
            source,
        };

        fs::create_dir_all(lock_path.parent().expect("the lock is in a folder"))
            .map_err(lock_error)?;
        let lock = fs::File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(lock_error)?;
        // Waits as long as the other add takes, a checkout; released when `lock` is dropped,
        // or its process ends.
        lock.lock().map_err(lock_error)?;

        // No hooks: the checkout runs `post-checkout`, which may install or build, and the
        // worktree is Postil's, not a checkout the engineer made.
        // Absolute pointers between the worktree and git's record of it, whatever the
        // engineer's config says (`worktree.useRelativePaths`, git 2.48): Postil finds the
        // record from the folder's path when the folder is gone.
        let mut args = without_hooks(&["-c", "worktree.useRelativePaths=false"]);
        if untrusted {
            args.extend([
                "-c",
                "filter.lfs.smudge=",
                "-c",
                "filter.lfs.process=",
                "-c",
                "filter.lfs.required=false",
            ]);
        }

        args.extend([
            "worktree",
            "add",
            "--quiet",
            "--lock",
            "--reason",
            "Postil's worktree of a thread: end the thread in Postil to remove it",
        ]);

        let mut args: Vec<&OsStr> = args.into_iter().map(OsStr::new).collect();
        match checkout {
            Checkout::New { branch, fork } => {
                args.extend([
                    OsStr::new("-b"),
                    OsStr::new(branch),
                    path.as_os_str(),
                    OsStr::new(fork),
                ]);
            }
            Checkout::Existing { branch } => {
                args.extend([path.as_os_str(), OsStr::new(branch)]);
            }
            Checkout::Detached { commit } => {
                args.extend([OsStr::new("--detach"), path.as_os_str(), OsStr::new(commit)]);
            }
        }

        run_git_with(self.place(), Search::Here, None, &args, None).map(drop)
    }

    /// The git directory every worktree of this repository shares, asked of git once.
    pub(crate) fn common_dir(&self) -> Result<&Path> {
        if let Some(dir) = self.common_dir.get() {
            return Ok(dir);
        }
        let common = self.root.join(rev_parse_path(
            &self.root,
            Search::Here,
            "--git-common-dir",
        )?);
        Ok(self.common_dir.get_or_init(|| common))
    }

    /// Whether the repository keeps its refs in tables all branches share, not in files.
    ///
    /// # Errors
    ///
    /// The git error when the common git dir cannot be read.
    pub(crate) fn keeps_refs_in_reftables(&self) -> Result<bool> {
        Ok(self.common_dir()?.join("reftable").is_dir())
    }

    /// The first of this linked worktree's git files, its record's and those of `branch` in the
    /// shared folder, that git did not write: neither a plain file nor a folder, or a branch
    /// that names another ref in place of a commit. Git writes through both.
    ///
    /// # Errors
    ///
    /// The git error when the common git dir cannot be read. A file or folder that cannot be read
    /// counts as one git did not write.
    pub(crate) fn file_git_did_not_write(&self, branch: &str) -> Result<Option<PathBuf>> {
        let common = self.common_dir()?;
        let reference = common.join("refs/heads").join(branch);
        let log = common.join("logs/refs/heads").join(branch);
        // Git's own file monitor, which the engineer may have turned on, listens here.
        let monitor = self.git_dir.join("fsmonitor--daemon.ipc");
        let mut left = vec![reference.clone(), log, self.git_dir.clone()];
        while let Some(path) = left.pop() {
            let kind = match path.symlink_metadata() {
                Ok(found) => found.file_type(),
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                // With reftable refs `refs/heads` is a file, and no branch has one of its own.
                Err(error)
                    if error.kind() == io::ErrorKind::NotADirectory
                        && self.keeps_refs_in_reftables()? =>
                {
                    continue;
                }
                Err(_) => return Ok(Some(path)),
            };
            if kind.is_dir() {
                let Ok(entries) = fs::read_dir(&path) else {
                    return Ok(Some(path));
                };
                left.extend(entries.flatten().map(|entry| entry.path()));
            } else if !(kind.is_file() || kind.is_socket() && path == monitor) {
                return Ok(Some(path));
            }
        }

        // Read once it is known to be a file: reading a pipe would wait for ever.
        let mut start = Vec::new();
        let read = fs::File::open(&reference)
            .and_then(|file| file.take(4).read_to_end(&mut start))
            .is_ok();

        Ok((read && start == b"ref:").then_some(reference))
    }

    /// Runs every later `git` of this working tree, an untrusted thread's on `branch`, inside a
    /// fence: it writes only what a commit there writes, whatever that thread's agent, which may
    /// still run, does to the files meanwhile.
    ///
    /// # Errors
    ///
    /// [`Error::WorktreeGitFiles`] when the fence cannot be put up, and git must then not run.
    pub(crate) fn fence_in(&mut self, branch: &str) -> Result<()> {
        self.fence =
            GitFence::around(&self.root, branch).map_err(|error| Error::WorktreeGitFiles {
                path: self.root.clone(),
                problem: format!("it cannot be sandboxed there: {error}"),
            })?;

        Ok(())
    }

    /// Where this working tree's `git` runs.
    fn place(&self) -> Place<'_> {
        Place {
            dir: &self.root,
            fence: self.fence.as_ref(),
        }
    }

    /// The folder in which git keeps its record of the linked worktree at `path`
    /// (`<common git dir>/worktrees/<name>`): the one the worktree's `.git` file names, and
    /// whose own `gitdir` file names `path` back, as git checks; or, when the worktree's
    /// folder is gone, the one whose `gitdir` file names `path`. `None` when git has none. Deleting
    /// that folder is what `git worktree prune` does for one worktree, without touching any other
    /// whose folder is missing (a disk not mounted).
    ///
    /// # Errors
    ///
    /// [`Error::NotAWorktree`] when `path` exists and has no `.git` file naming a folder in
    /// this repository's `worktrees/` (no `.git`, one that cannot be read, or one naming
    /// another place), and the git error when the common git dir cannot be read.
    pub(crate) fn worktree_record(&self, path: &Path) -> Result<Option<PathBuf>> {
        let not_ours = || Error::NotAWorktree {
            path: path.to_owned(),
        };

        let records = self.common_dir()?.join("worktrees");
        let pointer = match fs::read_to_string(path.join(".git")) {
            Ok(pointer) => pointer,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                // A folder that is there without a `.git` is no worktree: it is not freed.
                if path.symlink_metadata().is_ok() {
                    return Err(not_ours());
                }

                // `gitdir` holds the worktree's `.git` path as `git worktree add` wrote it
                // (possibly relative to `record` under `worktree.useRelativePaths=true`, or with
                // a symlinked ancestor such as `/var` vs `/private/var`).
                let wanted = normalize_missing_path(&path.join(".git"));
                let named = |record: &PathBuf| {
                    fs::read_to_string(record.join("gitdir")).is_ok_and(|gitdir| {
                        // `join` keeps an absolute path as it is.
                        let named = record.join(gitdir.trim_end_matches('\n'));
                        normalize_missing_path(&named) == wanted
                    })
                };

                let Ok(entries) = fs::read_dir(&records) else {
                    return Ok(None);
                };

                return Ok(entries
                    .flatten()
                    .map(|entry| entry.path())
                    .find(|record| named(record)));
            }
            Err(_) => return Err(not_ours()),
        };
        let record = pointer
            .strip_prefix("gitdir: ")
            .map(|record| PathBuf::from(record.trim_end_matches('\n')))
            .ok_or_else(not_ours)?;

        let records = fs::canonicalize(&records).map_err(|_| not_ours())?;
        // Relative to the worktree when `worktree.useRelativePaths` wrote it; `join` keeps an
        // absolute pointer as it is.
        let record = fs::canonicalize(path.join(record)).map_err(|_| not_ours())?;
        if record.parent() != Some(records.as_path()) {
            return Err(not_ours());
        }

        // And the record names this folder back, as git itself checks: a `.git` rewritten to
        // name another worktree's record (the engineer's own linked worktree) would otherwise
        // pass, and git would act on that worktree's index and branch.
        let back = fs::read_to_string(record.join("gitdir")).map_err(|_| not_ours())?;
        let back = record.join(back.trim_end_matches('\n'));
        let ours = fs::canonicalize(path.join(".git")).map_err(|_| not_ours())?;
        if fs::canonicalize(back).ok() != Some(ours) {
            return Err(not_ours());
        }

        // And the record's `commondir` resolves back to this repository's common git dir: a
        // tampered `commondir` pointing inside the worktree would redirect git's config and
        // hooks away from the real repository.
        let common_rel = fs::read_to_string(record.join("commondir")).map_err(|_| not_ours())?;
        let expected_common = fs::canonicalize(self.common_dir()?).map_err(|_| not_ours())?;
        let record_common = fs::canonicalize(record.join(common_rel.trim_end_matches('\n')))
            .map_err(|_| not_ours())?;
        if record_common != expected_common {
            return Err(not_ours());
        }

        Ok(Some(record))
    }

    /// The commit local branch `branch` names, or `None` when there is no such branch.
    ///
    /// # Errors
    ///
    /// The git error, such as a repository git cannot read.
    pub(crate) fn branch_commit(&self, branch: &str) -> Result<Option<String>> {
        self.ref_commit(&format!("refs/heads/{branch}"))
    }

    /// The commit `refs/remotes/<remote>/<branch>` names: the branch on `remote` as this
    /// repository last fetched or pushed it. `None` when it has none.
    ///
    /// # Errors
    ///
    /// As [`Repo::branch_commit`].
    pub(crate) fn remote_branch_commit(
        &self,
        remote: &str,
        branch: &str,
    ) -> Result<Option<String>> {
        self.ref_commit(&format!("refs/remotes/{remote}/{branch}"))
    }

    /// Where local branch `branch` lives on a remote: the remote and branch it tracks
    /// (`branch.<name>.remote` and `.merge`), else the branch of the same name on `origin`
    /// when there is one. `None` when there is neither.
    ///
    /// # Errors
    ///
    /// The git error when the config or the remotes cannot be read.
    pub(crate) fn upstream(&self, branch: &str) -> Result<Option<Upstream>> {
        let remote = self.config_value(&format!("branch.{branch}.remote"))?;
        // `.` is this repository itself: a branch tracking another local branch.
        if let Some(remote) = remote.filter(|remote| remote != ".") {
            let merge = self.config_value(&format!("branch.{branch}.merge"))?;
            let name = merge
                .as_deref()
                .and_then(|merge| merge.strip_prefix("refs/heads/"))
                .unwrap_or(branch);

            return Ok(Some(Upstream {
                remote,
                branch: name.to_owned(),
            }));
        }

        let remotes = git(self.place(), &["remote"])?;

        Ok(remotes
            .lines()
            .any(|remote| remote == "origin")
            .then(|| Upstream {
                remote: "origin".to_owned(),
                branch: branch.to_owned(),
            }))
    }

    /// The value of config `key`, or `None` when it is not set or empty.
    fn config_value(&self, key: &str) -> Result<Option<String>> {
        match git(self.place(), &["config", "--get", key]) {
            Ok(value) => Ok(Some(value.trim().to_owned()).filter(|value| !value.is_empty())),
            // `git config --get` exits 1, printing nothing, for a key that is not set.
            Err(Error::Git { stderr, .. }) if stderr.trim().is_empty() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// At most `most` of the commits reachable from `to` and not from `from`, newest first,
    /// each as its short id and subject: `"a1b2c3d Fix the parser"`.
    ///
    /// # Errors
    ///
    /// The git error, such as an id that names no commit.
    pub(crate) fn commits_between(&self, from: &str, to: &str, most: usize) -> Result<Vec<String>> {
        let range = format!("{from}..{to}");
        let count = format!("--max-count={most}");

        // With `log.showSignature` set, git writes a line or more about each signed commit's
        // signature before the commit's own.
        let log = ["log", "--no-show-signature", &count, "--format=%h %s"];
        let log = git(self.place(), &[&log[..], &[&range, "--"]].concat())?;

        Ok(log.lines().map(str::to_owned).collect())
    }

    /// The last [`FILE_COMMITS`] commits that touched `file`, newest first. Empty for a file
    /// with no commit yet, and in a repository with none.
    ///
    /// # Errors
    ///
    /// [`Error::OutsideRepository`] as for [`Repo::read`], and the git errors.
    pub(crate) fn file_commits(&self, file: &str) -> Result<Vec<FileCommit>> {
        self.check_path(file)?;
        if self.head()?.is_none() {
            return Ok(Vec::new());
        }

        let count = format!("--max-count={FILE_COMMITS}");
        // NUL between the fields and after each commit: no name or subject holds one.
        let format = "--format=%H%x00%an%x00%cI%x00%s%x00";
        let log = [
            // A name such as `a[1].txt` is that file, not a pattern.
            "--literal-pathspecs",
            "log",
            "--no-show-signature",
            "--no-color",
            &count,
            format,
            "HEAD",
            "--",
            file,
        ];
        let log = git(self.place(), &log)?;
        let fields: Vec<&str> = log.split('\0').collect();

        Ok(fields
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&[id, author, at, subject]| FileCommit {
                id: id.trim_start().to_owned(),
                author: author.to_owned(),
                at: at.to_owned(),
                subject: subject.to_owned(),
            })
            .collect())
    }

    /// What commit `id` changed in `file`, against its first parent; the whole file for a
    /// commit with none.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `id` is not a hexadecimal object id, and the errors of
    /// [`Repo::file_commits`].
    pub(crate) fn file_commit_diff(&self, file: &str, id: &str) -> Result<PageDiff> {
        check_object_id("commit", id)?;
        self.check_path(file)?;

        let parents = git(
            self.place(),
            &["log", "--no-show-signature", "-1", "--format=%P", id, "--"],
        )?;
        let before = match parents.split_whitespace().next() {
            Some(parent) => parent.to_owned(),
            None => self.empty_tree()?,
        };
        let file = format!(":(literal){file}");

        page_diff(self.place(), &[&before, id, "--", &file], DiffLimits::PAGE)
    }

    /// The id of the empty tree, whatever the repository's hash.
    fn empty_tree(&self) -> Result<String> {
        let id = git(self.place(), &["hash-object", "-t", "tree", "/dev/null"])?;
        Ok(id.trim().to_owned())
    }

    /// Pushes `commit` to `remote`'s `remote_branch` (strict fast-forward). The commit, not a
    /// local branch: what is recorded as pushed is what was, whatever a commit made on the
    /// branch meanwhile moved it to. The login shell's `search_path` is git's `PATH`: git runs
    /// the credential helpers the engineer set up (`gh auth git-credential`, `osxkeychain`)
    /// and their `pre-push` hook by it, and the app started from the Dock has a minimal
    /// `PATH`. The hook runs, unlike for Postil's own commits: this is the engineer's push to
    /// their remote, which a hook may guard (a secret scanner). Takes as long as the push and
    /// the hook.
    ///
    /// With `target.expected`, the push goes only onto that commit of the remote's branch: a branch
    /// deleted (its pull request merged) or moved since is refused, never made anew or moved
    /// back. The lease is all git checks of it; the push is still a fast-forward.
    ///
    /// # Errors
    ///
    /// The git error, such as a non-fast-forward rejection, a lease the remote's branch no
    /// longer holds, or a missing credential.
    pub(crate) fn push_commit_to(
        &self,
        remote: &str,
        commit: &str,
        target: &PushTarget<'_>,
        search_path: &OsStr,
    ) -> Result<()> {
        let PushTarget {
            branch: remote_branch,
            expected,
        } = *target;

        let refspec = format!("{commit}:refs/heads/{remote_branch}");
        let lease =
            expected.map(|sha| format!("--force-with-lease=refs/heads/{remote_branch}:{sha}"));
        let mut args = vec![OsStr::new("push"), OsStr::new("--quiet")];
        args.extend(lease.as_deref().map(OsStr::new));
        args.extend([OsStr::new(remote), OsStr::new(refspec.as_str())]);

        let mut command = git_command(self.place(), Search::Here);
        command.args(&args).env("PATH", search_path);

        output_of(command, &args, None).map(drop)
    }

    /// Whether `commit` is a first commit that holds no file, as [`Repo::make_first_commit`]
    /// makes: pushed, it shows nothing of the engineer's.
    ///
    /// # Errors
    ///
    /// The git error, such as an id that names no commit.
    pub(crate) fn is_empty_first_commit(&self, commit: &str) -> Result<bool> {
        // The parents, none for a first commit, then the tree.
        let made_of = git(
            self.place(),
            &["log", "--no-show-signature", "-1", "--format=%P %T", commit],
        )?;

        Ok(made_of.trim() == self.empty_tree()?)
    }

    /// Whether `remote` has no branch at all, asked over the network, for [`UPSTREAM_TIMEOUT`]
    /// at most.
    ///
    /// # Errors
    ///
    /// The git error, such as a remote that does not answer.
    pub(crate) fn remote_is_empty(&self, remote: &str, search_path: &OsStr) -> Result<bool> {
        let args = ["ls-remote", "--heads", "--", remote].map(OsStr::new);
        let mut command = git_command(self.place(), Search::Here);
        command.args(args).env("PATH", search_path);

        output_within(command, &args, None, UPSTREAM_TIMEOUT).map(|heads| heads.is_empty())
    }

    /// Pushes `commit` as `branch` to `remote`, which is empty: as [`Repo::push_commit_to`],
    /// with [`FIRST_PUSH_TIMEOUT`] for it, as it brings the whole history.
    ///
    /// # Errors
    ///
    /// As [`Repo::push_commit_to`].
    pub(crate) fn push_first(
        &self,
        remote: &str,
        commit: &str,
        branch: &str,
        search_path: &OsStr,
    ) -> Result<()> {
        let refspec = format!("{commit}:refs/heads/{branch}");
        let args = ["push", "--quiet", remote, &refspec].map(OsStr::new);

        let mut command = git_command(self.place(), Search::Here);
        command.args(args).env("PATH", search_path);

        output_within(command, &args, None, FIRST_PUSH_TIMEOUT).map(drop)
    }

    /// Makes local branch `branch` track the branch of its name on `remote`, pushed already, as
    /// `git push --set-upstream` does.
    ///
    /// # Errors
    ///
    /// The git error, such as a branch `remote` does not have.
    pub(crate) fn track(&self, branch: &str, remote: &str) -> Result<()> {
        let upstream = format!("--set-upstream-to={remote}/{branch}");
        git(self.place(), &["branch", "--quiet", &upstream, branch]).map(drop)
    }

    /// The branch `remote`'s HEAD names, as the last clone or `git remote set-head` recorded
    /// it (`refs/remotes/<remote>/HEAD`): its default branch. `None` when none is recorded.
    pub(crate) fn remote_head(&self, remote: &str) -> Option<String> {
        let head = format!("refs/remotes/{remote}/HEAD");
        let target = git(self.place(), &["symbolic-ref", "--quiet", &head]).ok()?;
        target
            .trim()
            .strip_prefix(&format!("refs/remotes/{remote}/"))
            .map(str::to_owned)
    }

    /// The remote to use for repository-wide operations (such as fetching a pull request ref):
    /// the current branch's tracked remote when set, else `origin` when configured, else the
    /// first remote listed by `git remote`. `None` when the repository has no remotes.
    ///
    /// # Errors
    ///
    /// The git error when the branch or remotes cannot be read.
    pub(crate) fn default_remote(&self) -> Result<Option<String>> {
        let branch = self.branch()?;
        // The tracked remote only, as `upstream` reads it: its fallback to `origin` is the one
        // below, which lists the remotes once.
        if !branch.is_empty()
            && let Some(remote) = self.config_value(&format!("branch.{branch}.remote"))?
            && remote != "."
        {
            return Ok(Some(remote));
        }

        let remotes = git(self.place(), &["remote"])?;
        let mut names = remotes.lines().map(str::trim).filter(|l| !l.is_empty());
        let first = names.clone().next();

        Ok(names
            .find(|name| *name == "origin")
            .or(first)
            .map(str::to_owned))
    }

    /// Fetches `pull/<number>/head` from `remote` into a PR-scoped ref (`refs/postil/pr/<number>`)
    /// without writing `FETCH_HEAD` or touching any local branch, and returns the resolved commit
    /// OID. Uses `search_path` so credential helpers on the user's `PATH` work when Postil is
    /// launched from the Dock.
    ///
    /// # Errors
    ///
    /// The git error when the fetch fails or the PR ref does not resolve to a commit.
    pub(crate) fn fetch_pr_head(
        &self,
        remote: &str,
        number: u64,
        search_path: &OsStr,
    ) -> Result<String> {
        let local_ref = format!("refs/postil/pr/{number}");
        self.fetch_ref(
            remote,
            &format!("pull/{number}/head"),
            &local_ref,
            search_path,
        )
    }

    /// Fetches `refs/heads/<base_branch>` from `remote` into a PR-scoped ref
    /// (`refs/postil/pr/<number>-base`) without writing `FETCH_HEAD` or touching any local
    /// branch, and returns the resolved commit OID. Uses `search_path` so credential helpers on
    /// the user's `PATH` work when Postil is launched from the Dock.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `base_branch` is not a valid branch name, or the git error
    /// when the fetch fails or the ref does not resolve to a commit.
    pub(crate) fn fetch_pr_base(
        &self,
        remote: &str,
        number: u64,
        base_branch: &str,
        search_path: &OsStr,
    ) -> Result<String> {
        let trimmed = base_branch.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('-')
            || git(
                self.place(),
                &["check-ref-format", &format!("refs/heads/{trimmed}")],
            )
            .is_err()
        {
            return Err(Error::BadRequest(format!(
                "invalid PR base branch name {base_branch:?}"
            )));
        }

        let local_ref = format!("refs/postil/pr/{number}-base");

        self.fetch_ref(
            remote,
            &format!("refs/heads/{trimmed}"),
            &local_ref,
            search_path,
        )
    }

    /// Fetches `source` from `remote` into `local_ref`, whatever that named before, and returns
    /// the commit it then names.
    fn fetch_ref(
        &self,
        remote: &str,
        source: &str,
        local_ref: &str,
        search_path: &OsStr,
    ) -> Result<String> {
        let refspec = format!("+{source}:{local_ref}");
        let args = [
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--quiet",
            remote,
            refspec.as_str(),
        ]
        .map(OsStr::new);

        let mut command = git_command(self.place(), Search::Here);
        command.args(args).env("PATH", search_path);
        drop(output_of(command, &args, None)?);

        self.ref_commit(local_ref)?.ok_or_else(|| Error::Git {
            command: format!("git fetch {remote} {refspec}"),
            stderr: format!("{local_ref} did not resolve to a commit"),
        })
    }

    /// The commit a thread with no notes starts from: the checked-out branch as its remote has
    /// it, when that only adds commits to `HEAD`, else `HEAD`. Postil merges on GitHub and
    /// leaves the engineer's branch alone, so `HEAD` lacks what was merged since they last
    /// pulled. `HEAD` too with no branch checked out and with no upstream.
    ///
    /// The remote is asked first, for [`UPSTREAM_TIMEOUT`] at most; when it does not answer,
    /// what this repository last fetched of it counts. The fetch moves the remote-tracking
    /// branch, as the engineer's own would: opening a pull request compares with it.
    ///
    /// `None` when the repository has no commit.
    ///
    /// # Errors
    ///
    /// As [`Repo::head`] and [`Repo::branch`].
    pub(crate) fn newest_base(&self, search_path: &OsStr) -> Result<Option<String>> {
        let (Some(head), branch) = (self.head()?, self.branch()?) else {
            return Ok(None);
        };
        let ahead = self
            .fetched_upstream(&branch, search_path)
            .ok()
            .flatten()
            .filter(|upstream| self.is_ancestor(&head, upstream).unwrap_or(false));

        // The engineer may have switched branches or committed during the fetch: the thread's
        // pull request goes to the branch checked out once this returns.
        let now = self.head()?;
        if now.as_ref() != Some(&head) || self.branch()? != branch {
            return Ok(now);
        }

        Ok(Some(ahead.unwrap_or(head)))
    }

    /// Fetches the branch that local branch `local` tracks into its remote-tracking branch and
    /// returns the commit that one then names, the fetch done or not. `None` when `local` is
    /// empty or tracks none, or nothing of it was ever fetched.
    fn fetched_upstream(&self, local: &str, search_path: &OsStr) -> Result<Option<String>> {
        if local.is_empty() {
            return Ok(None);
        }
        let Some(Upstream { remote, branch }) = self.upstream(local)? else {
            return Ok(None);
        };

        let refspec = format!("+refs/heads/{branch}:refs/remotes/{remote}/{branch}");
        let args = [
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            // Another's repository that cannot be reached would fail this one's fetch.
            "--no-recurse-submodules",
            "--quiet",
            "--",
            remote.as_str(),
            refspec.as_str(),
        ]
        .map(OsStr::new);

        let mut command = git_command(self.place(), Search::Here);
        command.args(args).env("PATH", search_path);
        // It may fail with no network, or lose the ref's lock to another start's fetch.
        drop(output_within(command, &args, None, UPSTREAM_TIMEOUT));

        self.remote_branch_commit(&remote, &branch)
    }

    /// Whether a merge is currently in progress in this worktree (`MERGE_HEAD` exists).
    ///
    /// # Errors
    ///
    /// The git error if `git rev-parse` fails unexpectedly.
    pub(crate) fn has_merge_head(&self) -> Result<bool> {
        Ok(self.merge_head()?.is_some())
    }

    /// Keeps what is in the working tree before it is thrown away: a commit of every tracked
    /// file and every untracked one that is not ignored ([`Repo::snapshot`]), on top of
    /// `HEAD`, under a ref of its own, `refs/postil/taken-back/<name>/<commit>`. It is on no
    /// branch and no push sends it; `git checkout <ref> -- <path>` brings a file back.
    /// Returns the ref, or `None` when there is nothing to keep: `HEAD` is `start` and the
    /// files are that commit's. `name` is reduced to what a ref may hold.
    ///
    /// # Errors
    ///
    /// As [`Repo::snapshot`], and the git errors; nothing is then kept, and the caller must
    /// not go on to throw the files away.
    pub(crate) fn keep_worktree(&self, start: &str, name: &str) -> Result<Option<String>> {
        let tree = self.snapshot()?;
        let head = self.head()?.ok_or(Error::NoCommit)?;
        let started = git(
            self.place(),
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{start}^{{tree}}"),
            ],
        )?;
        if head == start && tree.trim() == started.trim() {
            return Ok(None);
        }

        let message = "Postil: what was in the worktree before it was put back";
        let kept = git(
            self.place(),
            &[
                "-c",
                "commit.gpgSign=false",
                "commit-tree",
                tree.trim(),
                "-p",
                &head,
                "-m",
                message,
            ],
        )?;
        let kept = kept.trim();

        let name: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let short = kept.get(..12).unwrap_or(kept);
        let kept_at = format!("refs/postil/taken-back/{name}/{short}");
        git(self.place(), &["update-ref", &kept_at, kept])?;

        Ok(Some(kept_at))
    }

    /// The commit being merged into this worktree (`MERGE_HEAD`), or `None` with no merge
    /// under way.
    ///
    /// # Errors
    ///
    /// The git error if `git rev-parse` fails unexpectedly.
    pub(crate) fn merge_head(&self) -> Result<Option<String>> {
        self.ref_commit("MERGE_HEAD")
    }

    /// The content one side of the merge under way has at the unmerged `path`: stage 2 is the
    /// checked-out branch's, stage 3 the merged commit's. `None` when that side has no such
    /// file (it deleted it, or never had it), or the path is not unmerged.
    pub(crate) fn conflict_side(&self, stage: u8, path: &str) -> Option<Vec<u8>> {
        run_git_bytes(self.place(), None, &["show", &format!(":{stage}:{path}")]).ok()
    }

    /// How many characters long git writes the conflict markers of `path`: its
    /// `conflict-marker-size` attribute, or git's seven without one that is a number.
    pub(crate) fn conflict_marker_size(&self, path: &str) -> usize {
        const USUAL: usize = 7;
        let attribute = "conflict-marker-size";
        git(self.place(), &["check-attr", "-z", attribute, "--", path])
            .ok()
            .and_then(|listed| {
                listed
                    .split_terminator('\0')
                    .nth(2)
                    .and_then(|value| value.parse().ok())
            })
            .filter(|size| *size > 0)
            .unwrap_or(USUAL)
    }

    /// Sorted unique repository-relative paths currently marked unmerged (conflicted) in the
    /// index.
    ///
    /// # Errors
    ///
    /// The git error if `git ls-files --unmerged` fails.
    pub(crate) fn unmerged_paths(&self) -> Result<Vec<String>> {
        let listed = git(self.place(), &["ls-files", "--unmerged", "-z"])?;
        let mut paths = Vec::new();
        for entry in listed.split_terminator('\0') {
            if let Some((_, path)) = entry.split_once('\t')
                && paths.last().map(String::as_str) != Some(path)
            {
                paths.push(path.to_owned());
            }
        }

        Ok(paths)
    }

    /// Starts merging `commit` into the checked-out branch and stops before the commit (`git
    /// merge --no-commit --no-ff`), so the caller, not git, concludes it ([`Repo::commit_all`]).
    /// No hook runs, and no editor opens. For a thread's worktree only, with nothing left
    /// uncommitted in it: git refuses a merge over changes it would overwrite.
    ///
    /// A merge that stopped on conflicts is left as git left it, `MERGE_HEAD` and the unmerged
    /// paths with it, for the agent to resolve. One that failed for any other reason (unrelated
    /// histories, a file in the way) is taken back, so the worktree is as it was.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `commit` is not a hexadecimal object id, and the git error of
    /// a merge that could not start.
    pub(crate) fn merge_no_commit(&self, commit: &str) -> Result<MergeStart> {
        check_object_id("commit", commit)?;
        let merged = git(
            self.place(),
            &without_hooks(&[
                "merge",
                "--no-commit",
                "--no-ff",
                "--no-edit",
                "--quiet",
                commit,
            ]),
        );
        // Told from what git left, not from its exit status: a conflict exits 1, as other
        // failures do.
        let merging = self.has_merge_head()?;
        let unmerged = self.unmerged_paths()?;

        match merged {
            Ok(_) if !merging => Ok(MergeStart::UpToDate),
            Ok(_) => Ok(MergeStart::Clean),
            Err(_) if merging && !unmerged.is_empty() => Ok(MergeStart::Conflicts(unmerged)),
            Err(error) => {
                if merging {
                    self.abort_merge().ok();
                }
                Err(error)
            }
        }
    }

    /// Takes back the merge under way in this worktree (`git merge --abort`): the files and the
    /// index go back to `HEAD`. For a thread's worktree only: it throws the resolutions away.
    ///
    /// # Errors
    ///
    /// The git error, such as no merge being under way.
    pub(crate) fn abort_merge(&self) -> Result<()> {
        git(self.place(), &without_hooks(&["merge", "--abort"])).map(drop)
    }

    /// Marks `paths` resolved in the index as they are in the working tree (`git add`), a path
    /// deleted there as deleted. No hook runs.
    ///
    /// # Errors
    ///
    /// The git error.
    pub(crate) fn stage(&self, paths: &[String]) -> Result<()> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut args = without_hooks(&["add", "--all", "--sparse", "--"]);
        args.extend(paths.iter().map(String::as_str));

        git(self.place(), &args).map(drop)
    }

    /// The commit a local branch `branch` (`refs/heads/<branch>`) resolves to, if it exists.
    pub(crate) fn local_branch_commit(&self, branch: &str) -> Result<Option<String>> {
        let trimmed = branch.trim();
        if trimmed.is_empty() || trimmed.starts_with('-') {
            return Ok(None);
        }
        self.branch_commit(trimmed)
    }

    /// The commit the full ref name `name` (or `HEAD`) resolves to, or `None` when it names
    /// nothing.
    fn ref_commit(&self, name: &str) -> Result<Option<String>> {
        let name = format!("{name}^{{commit}}");
        match git(self.place(), &["rev-parse", "--verify", "--quiet", &name]) {
            Ok(id) => Ok(Some(id.trim_end().to_owned())),
            // With `--quiet`, a name that resolves to nothing exits 1 and prints nothing. Any
            // other failure prints why.
            Err(Error::Git { stderr, .. }) if stderr.trim().is_empty() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Whether `commit` is `descendant` or one of its ancestors.
    ///
    /// # Errors
    ///
    /// The git error, such as an id that names no commit.
    pub(crate) fn is_ancestor(&self, commit: &str, descendant: &str) -> Result<bool> {
        match git(
            self.place(),
            &["merge-base", "--is-ancestor", commit, descendant],
        ) {
            Ok(_) => Ok(true),
            // Exit 1 with nothing on stderr is "not an ancestor"; a bad id prints why.
            Err(Error::Git { stderr, .. }) if stderr.trim().is_empty() => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// The full id of the commit `commit` (a hexadecimal id, full or short) names, or `None`
    /// when the repository has no such commit: one `git gc` pruned after a rebase, say.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `commit` is not a hexadecimal object id, and the other git
    /// errors, such as an id of an object that is not a commit, or a short id that names more
    /// than one object.
    pub(crate) fn resolve_commit(&self, commit: &str) -> Result<Option<String>> {
        check_object_id("commit", commit)?;
        self.ref_commit(commit)
    }

    /// The paths that differ between commits `from` and `to` (or two snapshot trees,
    /// [`Repo::snapshot`]), each with how it changed, in git's order. A rename is a deletion
    /// and an addition (`--no-renames`), so a file moved into a folder no node covers reads as
    /// added. A submodule is left out, as [`Repo::files`] leaves it out. Reads the two trees,
    /// not the disk.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when an id is not a hexadecimal object id, and the git error,
    /// such as a commit the repository does not have.
    pub(crate) fn changed_paths(&self, from: &str, to: &str) -> Result<Vec<ChangedPath>> {
        check_object_id("commit", from)?;
        check_object_id("commit", to)?;

        let args = [
            "diff",
            "--name-status",
            "-z",
            "--no-renames",
            "--ignore-submodules=all",
            "--no-ext-diff",
            from,
            to,
            "--",
        ];
        let listed = git(self.place(), &args)?;

        // `<status>\0<path>\0` for each path: with `-z` the path is written as it is, unquoted.
        let mut fields = listed.split_terminator('\0');
        let mut changed = Vec::new();
        while let Some(status) = fields.next() {
            let change = match status {
                "A" => Change::Added,
                "D" => Change::Deleted,
                "M" => Change::Modified,
                "T" => Change::TypeChanged,
                // Unmerged (`U`) and unknown (`X`) entries are in no diff of two commits.
                other => {
                    return Err(Error::Git {
                        command: args.join(" "),
                        stderr: format!("(no error output, and an unexpected status {other:?})"),
                    });
                }
            };

            let Some(path) = fields.next() else {
                return Err(Error::Git {
                    command: args.join(" "),
                    stderr: format!("(no error output, and status {status} has no path)"),
                });
            };
            changed.push(ChangedPath {
                change,
                path: path.to_owned(),
            });
        }

        Ok(changed)
    }

    /// The paths that differ between commits `from` and `to`, then those each commit of `to` that
    /// `from` lacks changed, each with whether it is or was a submodule: what a push of `to`
    /// sends, a file one commit adds and a later one deletes among it. A path can come twice.
    ///
    /// # Errors
    ///
    /// As [`Repo::changed_paths`].
    pub(crate) fn changed_with_submodules(
        &self,
        from: &str,
        to: &str,
    ) -> Result<Vec<(String, bool)>> {
        check_object_id("commit", from)?;
        check_object_id("commit", to)?;

        let raw = [
            "--raw",
            "-z",
            "--no-renames",
            "--ignore-submodules=none",
            "--no-ext-diff",
        ];
        let between = [&["diff"], &raw[..], &[from, to, "--"]].concat();
        let range = format!("{from}..{to}");
        // A merge as its first parent sees it, so what it changes itself is told as well.
        let each = [
            "--format=",
            "--no-show-signature",
            "--diff-merges=first-parent",
        ];
        let args = [&["log"], &raw[..], &each[..], &[&range, "--"]].concat();
        let listed = git(self.place(), &between)? + &git(self.place(), &args)?;

        // `:<old mode> <new mode> <old id> <new id> <status>\0<path>\0` for each path.
        let mut fields = listed.split_terminator('\0');
        let mut changed = Vec::new();
        while let Some(entry) = fields.next() {
            let Some(path) = fields.next() else {
                return Err(Error::Git {
                    command: args.join(" "),
                    stderr: format!("(no error output, and {entry:?} has no path)"),
                });
            };
            let is_submodule = entry
                .trim_start_matches(':')
                .split(' ')
                .take(2)
                .any(|mode| mode == "160000");
            changed.push((path.to_owned(), is_submodule));
        }

        Ok(changed)
    }

    /// Which of `paths` (relative to the root) git ignores in this working tree, by its own
    /// `.gitignore` files and the repository's exclude rules, asked in one `git check-ignore`.
    /// A path git cannot judge counts as not ignored: its callers then leave the folder
    /// out, the safe side. git stops at such a path with an error for the whole batch, so the
    /// paths are then asked one at a time, and only the one git cannot judge is lost.
    pub(crate) fn ignored_among(&self, paths: &[String]) -> HashSet<String> {
        if paths.is_empty() {
            return HashSet::new();
        }

        // Paths on standard input, each ended by a NUL, as git writes back the ignored ones: no
        // path is read as an option, and a newline in one is no separator.
        let mut input = Vec::new();
        for path in paths {
            input.extend_from_slice(path.as_bytes());
            input.push(0);
        }

        let args = ["check-ignore", "--stdin", "-z"].map(OsStr::new);
        let listed = match run_git_with(self.place(), Search::Here, None, &args, Some(&input)) {
            Ok(listed) => listed,
            // Exit 1, with nothing on standard error, is "none ignored".
            Err(Error::Git { stderr, .. }) if stderr.trim().is_empty() => return HashSet::new(),
            Err(_) if paths.len() > 1 => {
                return paths
                    .iter()
                    .flat_map(|path| self.ignored_among(std::slice::from_ref(path)))
                    .collect();
            }
            Err(_) => return HashSet::new(),
        };

        String::from_utf8_lossy(&listed)
            .split_terminator('\0')
            .map(str::to_owned)
            .collect()
    }

    /// Puts the working tree back to branch `branch` at commit `commit`: the branch is checked
    /// out and moved there, tracked files are restored, and untracked files that are not
    /// ignored are deleted, a repository cloned among them included. Ignored files (the cloned
    /// build folders) stay, and so do a submodule's own changes. No hook runs. For a
    /// thread's worktree only: it throws work away, a commit made on another branch since
    /// included.
    ///
    /// # Errors
    ///
    /// The git errors.
    pub(crate) fn reset_to(&self, branch: &str, commit: &str) -> Result<()> {
        let checkout = ["checkout", "--quiet", "--force", "-B", branch, commit];
        let restore = ["reset", "--quiet", "--hard"];
        // An untrusted thread's fence closes the file all branches share with reftable refs, which
        // the checkout writes even to leave the branch where it is.
        let there = self.keeps_refs_in_reftables()?
            && self.branch()? == branch
            && self.head()?.as_deref() == Some(commit);
        let back: &[&str] = if there { &restore } else { &checkout };
        git(self.place(), &without_hooks(back))?;

        // Forced twice: a repository an agent cloned inside the worktree goes too.
        let clean = ["clean", "-d", "--force", "--force", "--quiet"];

        git(self.place(), &without_hooks(&clean)).map(drop)
    }

    /// Deletes the local branch `branch` while it names commit `expected`, and keeps it when it
    /// names another commit (one made on it since) or a working tree has it checked out (the
    /// engineer's own, or any linked worktree): either way it is someone's now. The delete
    /// itself is `update-ref -d <ref> <expected>`, which refuses a branch that moved
    /// meanwhile. A branch that does not exist (never made, or deleted by hand) is already as
    /// asked.
    ///
    /// # Errors
    ///
    /// The git errors.
    pub(crate) fn delete_branch_at(&self, branch: &str, expected: &str) -> Result<()> {
        let name = format!("refs/heads/{branch}");

        // One line per branch: its commit, then the folder that has it checked out, empty when
        // none does. No line: no such branch.
        let format = "--format=%(objectname) %(worktreepath)";
        let line = git(self.place(), &["for-each-ref", format, &name])?;
        let Some((at, checked_out)) = line.trim_end_matches('\n').split_once(' ') else {
            return Ok(());
        };
        if at != expected || !checked_out.is_empty() {
            // Kept.
            return Ok(());
        }

        match git(self.place(), &["update-ref", "-d", &name, expected]) {
            Ok(_) => Ok(()),
            // Refused: when the branch moved between the two calls, it is kept, which is the
            // point; any other failure is git's to report.
            Err(error) => {
                let now = git(self.place(), &["rev-parse", "--verify", "--quiet", &name]);
                match now {
                    Ok(now) if now.trim_end() != expected => Ok(()),
                    // Deleted meanwhile: as asked. As in `ref_commit`, nothing on stderr is a
                    // name that resolves to nothing.
                    Err(Error::Git { stderr, .. }) if stderr.trim().is_empty() => Ok(()),
                    _ => Err(error),
                }
            }
        }
    }

    /// Checks out the submodules `.gitmodules` names, when there is one. A new worktree has
    /// none checked out. May fetch over the network. Git asks for no credential
    /// (`GIT_TERMINAL_PROMPT=0`); an ssh key with a passphrase can still ask on the terminal
    /// Postil was started from.
    ///
    /// # Errors
    ///
    /// The git error, such as a submodule that cannot be fetched.
    pub(crate) fn update_submodules(&self) -> Result<()> {
        if !self.root.join(".gitmodules").exists() {
            return Ok(());
        }
        let update = ["submodule", "update", "--init", "--quiet"];
        git(self.place(), &without_hooks(&update)).map(drop)
    }

    /// The engineer's changes since the last commit, for the warning at send: the entries
    /// `git status` lists, each its path and a rename's source. An untracked folder is one
    /// entry (`dir/`), as `git status` shows it, not one per file in it, so a large one counts
    /// once and costs little. Takes no optional lock (`--no-optional-locks`): the engineer may
    /// be committing in a terminal meanwhile.
    ///
    /// # Errors
    ///
    /// The git error.
    pub(crate) fn uncommitted(&self) -> Result<Vec<(String, Option<String>)>> {
        let status = git(
            self.place(),
            &[
                "--no-optional-locks",
                "status",
                "--porcelain",
                "-z",
                "--untracked-files=normal",
            ],
        )?;
        Ok(status_entries(&status)
            .into_iter()
            .map(|(_, path, source)| (path.to_owned(), source.map(str::to_owned)))
            .collect())
    }

    /// The paths with changes git would commit, as `git status` lists them: tracked files
    /// changed or deleted, and files that are neither tracked nor ignored. Empty when the
    /// working tree is clean. Ignored files are not listed.
    ///
    /// # Errors
    ///
    /// The git error.
    pub(crate) fn changed(&self) -> Result<Vec<String>> {
        let status = git(
            self.place(),
            // Without taking the index's lock: the engineer may be using git in this worktree.
            &[
                "--no-optional-locks",
                "status",
                "--porcelain",
                "-z",
                "--untracked-files=all",
            ],
        )?;
        Ok(status_entries(&status)
            .into_iter()
            .map(|(_, path, _)| path.to_owned())
            .collect())
    }

    /// Commits every change in the working tree with `message`, and returns the commit
    /// `HEAD` names afterwards: the new one, or the one before when nothing was staged. Ignored
    /// files stay out, and so do changes inside a submodule or a repository the working tree
    /// holds, which `git add` does not stage. Runs `git add --all` and `git commit` on the
    /// working tree's own index, so it is for a thread's worktree, never the engineer's.
    ///
    /// The commit runs no hook (`core.hooksPath` emptied: `--no-verify` alone still runs
    /// `prepare-commit-msg` and `post-commit`) and keeps the message as it is
    /// (`--cleanup=verbatim`, so a note's line starting with `#` stays), but for its closing
    /// keywords, every one defused: such a commit, once merged into the default branch, would
    /// close the issue it names, and the pull request's body alone says which issue the work
    /// closes (docs/design.md, "Closing keywords"). It is not signed: it
    /// runs on the page's request thread or an agent's reader thread, where a signer asking for
    /// a passphrase would stall every request or the run, and it is Postil's snapshot, not the
    /// engineer's commit. The author follows the git config.
    ///
    /// # Errors
    ///
    /// The git errors, such as a missing `user.name`, or a working tree with no commit.
    pub(crate) fn commit_all(&self, message: &str) -> Result<String> {
        // Never stage over unmerged conflict entries: `git add --all` would mark conflict
        // markers as resolved and commit `<<<<<<<` into the thread's branch.
        let unmerged = self.unmerged_paths()?;
        if !unmerged.is_empty() {
            return Err(Error::Git {
                command: "commit".to_owned(),
                stderr: format!("unresolved merge conflicts in {}", unmerged.join(", ")),
            });
        }

        let merging = self.has_merge_head()?;
        // No hooks: writing the index runs `post-index-change`. `--sparse` (git 2.34): in a
        // worktree with a sparse checkout, which it takes from the engineer's, a file the agent
        // writes outside the patterns is refused without it ("outside of your sparse-checkout
        // definition"), and every later commit of the thread fails with it.
        git(self.place(), &without_hooks(&["add", "--all", "--sparse"]))?;

        // What was staged, not what `git status` lists: a submodule or a repository inside
        // the worktree with changes of its own is listed, but `git add` stages nothing for it,
        // and a commit of nothing fails. `diff --cached --quiet` exits 1 when there is any.
        // When `MERGE_HEAD` is present (e.g. conflicts all resolved in favor of `HEAD`), git
        // still needs a merge commit even if the staged tree matches `HEAD`.
        let staged = git(
            self.place(),
            &[
                "diff",
                "--cached",
                "--quiet",
                "--no-ext-diff",
                "--no-textconv",
                "--ignore-submodules=none",
            ],
        )
        .is_err();
        if staged || merging {
            git(
                self.place(),
                &without_hooks(&[
                    "-c",
                    "commit.gpgSign=false",
                    "commit",
                    "--quiet",
                    "--no-verify",
                    "--cleanup=verbatim",
                    "--message",
                    &defuse(message, None, Markup::Plain),
                ]),
            )?;
        }

        self.head()?.ok_or_else(|| Error::Git {
            command: "rev-parse HEAD".to_owned(),
            stderr: "the worktree has no commit".to_owned(),
        })
    }

    /// The changes from commit `from` to commit `to` as a patch `git apply` takes: binary
    /// files included, renames found. The options fix the format whatever the engineer's git
    /// config says, as for [`Repo::diff`].
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `from` or `to` is not a hexadecimal object id, and the git
    /// errors, such as an id that names no commit.
    pub(crate) fn patch(&self, from: &str, to: &str) -> Result<Vec<u8>> {
        self.patch_with(from, to, "--find-renames")
    }

    /// [`Repo::patch`], with `renames` either `--find-renames` or `--no-renames`, which makes a
    /// rename a file deleted and one added.
    fn patch_with(&self, from: &str, to: &str, renames: &str) -> Result<Vec<u8>> {
        check_object_id("commit", from)?;
        check_object_id("commit", to)?;
        run_git_bytes(
            self.place(),
            None,
            &[
                "-c",
                "core.quotePath=false",
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--binary",
                renames,
                // Whatever `diff.context` says: `git apply` refuses a hunk that removes a line
                // with no line around it, and places by the lines around.
                "--unified=3",
                // A submodule's move as `Subproject commit` lines `git apply` takes, whatever
                // `diff.submodule` or `diff.ignoreSubmodules` say: else it is left out.
                "--submodule=short",
                "--ignore-submodules=none",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                from,
                to,
                "--",
            ],
        )
    }

    /// Applies the changes from commit `from` to commit `to` ([`Repo::patch`]) to the working
    /// tree's files, leaving the index alone. All or nothing: git refuses the whole patch when
    /// any part of it does not fit, and [`Repo::check_room`] what git would find out too late,
    /// and then nothing changes. An empty patch changes nothing.
    ///
    /// # Errors
    ///
    /// As [`Repo::patch`]; the git error, naming each file that does not fit.
    pub(crate) fn apply(&self, from: &str, to: &str) -> Result<()> {
        let changes = self.file_changes(from, to)?;
        self.check_room(&changes)?;
        let patch = self.patch(from, to)?;
        if patch.is_empty() {
            return Ok(());
        }

        let args = ["apply", "--whitespace=nowarn", "-"].map(OsStr::new);
        let kept = self.keep(&changes)?;

        match run_git_with(self.place(), Search::Here, None, &args, Some(&patch)) {
            Ok(_) => {
                kept.forget();
                Ok(())
            }
            Err(error) => Err(kept.restore(error)),
        }
    }

    /// A name no other Apply uses, in this window or another, for what one needs on the disk.
    fn apply_scratch(&self, what: &str) -> PathBuf {
        static APPLIES: AtomicU64 = AtomicU64::new(0);
        loop {
            let path = self.postil_dir().join("apply").join(format!(
                "{}.{}.{what}",
                std::process::id(),
                APPLIES.fetch_add(1, Ordering::Relaxed)
            ));
            // Copies an earlier process could not put back stay, also when its number is reused.
            if !path.exists() {
                return path;
            }
        }
    }

    /// Copies of the files `changes` writes or removes.
    fn keep(&self, changes: &FileChanges) -> Result<kept::Kept> {
        let written = changes.written.iter().map(|file| &file.path);
        let paths = written.chain(&changes.removed);
        kept::Kept::copy(
            self.apply_scratch("kept"),
            paths.map(|path| self.root.join(path)),
        )
    }

    /// Applies the changes from commit `from` to commit `to` with `git apply --3way`, so a hunk
    /// that overlaps the engineer's own edits is merged, with conflict markers where it clashes,
    /// instead of refusing the whole patch. Returns the files that clash, none when the patch
    /// applies cleanly; `Err` only when git applied nothing.
    ///
    /// `--3way` stages what it applies, and wants each file it patches to match the index: it
    /// runs through an index of Postil's own instead, the engineer's with every tracked change
    /// of the working tree added, and each untracked file the patch writes, which is deleted
    /// after. The engineer's index is left as it was, and unstaged edits are what the patch
    /// merges into. A rename onto a file that is there is applied as a new file, which merges
    /// with that one: git writes a rename over it, without a word.
    ///
    /// # Errors
    ///
    /// As [`Repo::patch`]; [`Error::CopyIndex`] when the index cannot be copied;
    /// [`Error::ReadWorkingTree`] when the working tree's tracked changes cannot be added to it;
    /// the git error when git cannot apply or 3-way merge the patch, as [`Repo::check_room`].
    pub(crate) fn apply_three_way(&self, from: &str, to: &str) -> Result<Clashes> {
        let changes = self.file_changes(from, to)?;
        self.check_room(&changes)?;

        let written = &changes.written;
        let renames = if written.iter().any(|file| self.renamed_onto(file)) {
            "--no-renames"
        } else {
            "--find-renames"
        };
        let patch = self.patch_with(from, to, renames)?;
        if patch.is_empty() {
            return Ok(Clashes::default());
        }

        let index = self.apply_scratch("index");
        let _removed = RemovedOnDrop(index.clone());
        self.copy_index(&index)?;

        // Told apart from the apply's own failure: a tracked file git cannot read here is no
        // conflict of the patch's.
        let add = without_hooks(&["add", "--update"]);
        run_git(self.place(), Some(&index), &add).map_err(|error| match error {
            Error::Git { stderr, .. } => Error::ReadWorkingTree { stderr },
            error => error,
        })?;
        self.add_untracked(written, &index)?;

        let unmerged = || {
            run_git(
                self.place(),
                Some(&index),
                &["ls-files", "--unmerged", "-z"],
            )
            .unwrap_or_default()
        };
        let before = unmerged();

        let apply = without_hooks(&["apply", "--3way", "--whitespace=nowarn", "-"]);
        let args: Vec<&OsStr> = apply.into_iter().map(OsStr::new).collect();
        let kept = self.keep(&changes)?;

        match run_git_with(
            self.place(),
            Search::Here,
            Some(&index),
            &args,
            Some(&patch),
        ) {
            Ok(_) => {
                kept.forget();
                Ok(Clashes::default())
            }
            Err(error) => {
                // Only treat a failed `git apply --3way` as applied-with-conflicts when git
                // actually wrote new unmerged conflict entries into Postil's temp index. When a
                // later file in a multi-file patch fails `check_patch_list`, git aborts before
                // writing anything to disk even though stderr still mentions "with conflicts".
                let before: HashSet<&str> = before.split('\0').collect();

                // Each `<mode> <object> <stage>\t<path>`, a path's stages one after the other.
                let mut clashed: Vec<String> = unmerged()
                    .split('\0')
                    .filter(|entry| !before.contains(entry))
                    .filter_map(|entry| Some(entry.split_once('\t')?.1.to_owned()))
                    .collect();
                clashed.dedup();

                let says = matches!(&error, Error::Git { stderr, .. }
                    if stderr.contains("with conflicts"));
                if !says || clashed.is_empty() {
                    return Err(kept.restore(error));
                }

                kept.forget();
                Ok(self.clashes(clashed))
            }
        }
    }

    /// What the changes from commit `from` to commit `to` do to each file.
    fn file_changes(&self, from: &str, to: &str) -> Result<FileChanges> {
        check_object_id("commit", from)?;
        check_object_id("commit", to)?;
        let args = [
            "diff-tree",
            "-r",
            "-z",
            "--raw",
            "--find-renames",
            from,
            to,
            "--",
        ];
        let raw = run_git_bytes(self.place(), None, &args)?;
        let path = |bytes: &[u8]| PathBuf::from(OsStr::from_bytes(bytes));

        // Each `:<old mode> <new mode> <old id> <new id> <status>`, then its path, or for a
        // rename the old one and the new one.
        let mut fields = raw.split(|&byte| byte == 0);
        let mut changes = FileChanges::default();
        while let (Some(head), Some(first)) = (fields.next(), fields.next()) {
            let words: Vec<&[u8]> = head.split(|&byte| byte == b' ').collect();
            let [_, mode, old, new, status] = words[..] else {
                break;
            };

            if status == b"D" {
                changes.removed.insert(path(first));
                continue;
            }

            let renamed = if status.starts_with(b"R") {
                changes.removed.insert(path(first));
                fields.next()
            } else {
                None
            };
            changes.written.push(Written {
                path: path(renamed.unwrap_or(first)),
                kind: match mode {
                    b"120000" => FileKind::Link,
                    b"160000" => FileKind::Submodule,
                    _ => FileKind::Regular,
                },
                added: status == b"A",
                from: renamed.map(|_| path(first)),
                edited: old != new,
            });
        }

        Ok(changes)
    }

    /// Refuses `changes` that write a file where the working tree has a folder, or into a
    /// folder where it has a file. git finds that out only as it writes, and says it less well:
    /// what it did by then is undone ([`kept::Kept`]). Refuses too a new
    /// file where there is a symbolic link, or the other way round: the two would be merged into
    /// the link's target.
    fn check_room(&self, changes: &FileChanges) -> Result<()> {
        let found = |path: &Path| fs::symlink_metadata(self.root.join(path)).ok();
        let refused = |what: String| Error::Git {
            command: "apply".to_owned(),
            stderr: what,
        };
        for file in &changes.written {
            let path = &file.path;
            for folder in path.ancestors().skip(1) {
                let taken = found(folder).is_some_and(|there| !there.is_dir());
                if taken && !changes.removed.contains(folder) {
                    let (folder, path) = (folder.display(), path.display());

                    return Err(refused(format!(
                        "{folder} is a file here, and {path} needs a folder of that name"
                    )));
                }
            }
            let Some(there) = found(path) else {
                continue;
            };
            let name = path.display();
            if there.is_dir() {
                let goes = file.kind == FileKind::Submodule || self.goes(path, &changes.removed);
                if !goes {
                    return Err(refused(format!(
                        "{name} is a folder here, and a file there"
                    )));
                }
            } else if !self.itself(file) && there.is_symlink() != (file.kind == FileKind::Link) {
                return Err(refused(format!(
                    "{name} is a symbolic link on one side, and a file on the other"
                )));
            }
        }

        Ok(())
    }

    /// Whether nothing is left of folder `dir` once the files `removed` are: git can then write
    /// a file of its name. One that cannot be read is said to stay.
    fn goes(&self, dir: &Path, removed: &HashSet<PathBuf>) -> bool {
        let Ok(mut entries) = fs::read_dir(self.root.join(dir)) else {
            return false;
        };
        entries.all(|entry| {
            entry.is_ok_and(|entry| {
                let path = dir.join(entry.file_name());
                if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    // git removes a folder with the last file it removes from it, never one that
                    // was empty.
                    fs::read_dir(entry.path()).is_ok_and(|mut inner| inner.next().is_some())
                        && self.goes(&path, removed)
                } else {
                    removed.contains(&path)
                }
            })
        })
    }

    /// Whether `file` is renamed to a name that is taken in the working tree by another file.
    /// On a disk that ignores case it may be its own, of which git refuses a plain rename, but
    /// not one that edits the file as well.
    fn renamed_onto(&self, file: &Written) -> bool {
        let taken = fs::symlink_metadata(self.root.join(&file.path)).is_ok();
        file.from.is_some() && taken && !(file.edited && self.itself(file))
    }

    /// Whether what is at the name of `file` in the working tree is the file it was before the
    /// change: not one added, nor one renamed, unless the disk ignores case and only that changed.
    fn itself(&self, file: &Written) -> bool {
        use std::os::unix::fs::MetadataExt as _;
        let place = |path: &Path| {
            let found = fs::symlink_metadata(self.root.join(path)).ok()?;
            Some((found.dev(), found.ino()))
        };
        match &file.from {
            Some(from) => place(from).is_some_and(|there| place(&file.path) == Some(there)),
            None => !file.added,
        }
    }

    /// Adds to `index` each of the `written` files that is in the working tree and not in
    /// `index`: one the engineer has not added yet, as a file an earlier apply made.
    /// `git apply --3way` refuses the whole patch over it otherwise, when two threads each add
    /// the same file.
    fn add_untracked(&self, written: &[Written], index: &Path) -> Result<()> {
        let tracked = run_git_bytes(self.place(), Some(index), &["ls-files", "-z"])?;
        let tracked: HashSet<&[u8]> = tracked.split(|&byte| byte == 0).collect();

        let mut add = Vec::new();
        for file in written.iter().filter(|file| file.kind == FileKind::Regular) {
            let name = file.path.as_os_str().as_bytes();
            let found = fs::symlink_metadata(self.root.join(&file.path));
            if !tracked.contains(name) && found.is_ok_and(|found| found.is_file()) {
                add.extend_from_slice(name);
                add.push(0);
            }
        }

        if add.is_empty() {
            return Ok(());
        }
        let args = ["update-index", "--add", "-z", "--stdin"].map(OsStr::new);

        run_git_with(self.place(), Search::Here, Some(index), &args, Some(&add))
            .map(drop)
            .map_err(|error| match error {
                Error::Git { stderr, .. } => Error::ReadWorkingTree { stderr },
                error => error,
            })
    }

    /// The files that `clashed`, told apart by whether git marked the conflict in them. It
    /// cannot in a binary one, and leaves the engineer's as it was.
    fn clashes(&self, clashed: Vec<String>) -> Clashes {
        let marked = |line: &[u8]| line.starts_with(b"<<<<<<< ");
        let (conflicts, kept) = clashed.into_iter().partition(|path| {
            fs::read(self.root.join(path))
                .is_ok_and(|text| text.split(|&byte| byte == b'\n').any(marked))
        });
        Clashes { conflicts, kept }
    }

    /// Searches the repository's files with `git grep`, those git does not have yet after the
    /// tracked ones and the ignored ones not at all, returning up to [`MAX_SEARCH_MATCHES`]
    /// matches.
    ///
    /// The new files are listed and searched by name: `git grep --untracked` leaves out tracked
    /// files that an ignore rule matches, and fails on a folder it cannot open.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `query` is empty or git cannot read it (an invalid regular
    /// expression, a bad path glob), or the git error.
    pub(crate) fn grep(
        &self,
        query: &str,
        case_sensitive: bool,
        regex: bool,
        path_glob: Option<&str>,
    ) -> Result<Vec<SearchMatch>> {
        if query.is_empty() {
            return Err(Error::BadRequest("search query cannot be empty".to_owned()));
        }

        let glob = path_glob.map(str::trim).filter(|glob| !glob.is_empty());
        let mut args: Vec<&str> = vec!["grep", "-z", "-n", "--column", "-I", "--no-color"];
        if !case_sensitive {
            args.push("--ignore-case");
        }
        if regex {
            args.push("--extended-regexp");
        } else {
            args.push("--fixed-strings");
        }
        args.extend(["-e", query]);

        // A file that cannot be read fails git where it finds nothing: said only when no other
        // file has a match either.
        let mut failed = None;
        let mut matches = Vec::new();
        let in_tracked = [&args[..], &["--"], glob.as_slice()].concat();
        match self.grep_with(&in_tracked, MAX_SEARCH_MATCHES) {
            Ok(found) => matches = found,
            Err(error @ Error::Git { .. }) => failed = Some(error),
            Err(error) => return Err(error),
        }
        if matches.len() >= MAX_SEARCH_MATCHES {
            return Ok(matches);
        }

        // Listed after the tracked files were searched, which has refused a glob git cannot read.
        let others = ["ls-files", "-z", "--others", "--exclude-standard", "--"];
        let listed = git(self.place(), &[&others[..], glob.as_slice()].concat())?;
        // git lists an untracked repository as its directory, with a trailing slash.
        let new_files: Vec<&str> = listed
            .split_terminator('\0')
            .filter(|path| !path.ends_with('/'))
            .collect();
        // `submodule.recurse` in the engineer's settings makes git refuse `--untracked`.
        args.extend(["--untracked", "--no-recurse-submodules"]);
        for paths in new_files.chunks(MAX_GREP_PATHS) {
            // As they are named: a `*` in a name is no glob.
            let in_new = [&["--literal-pathspecs"], &args[..], &["--"], paths].concat();
            match self.grep_with(&in_new, MAX_SEARCH_MATCHES - matches.len()) {
                Ok(found) => matches.extend(found),
                Err(error @ Error::Git { .. }) => failed = failed.or(Some(error)),
                Err(error) => return Err(error),
            }
            if matches.len() >= MAX_SEARCH_MATCHES {
                break;
            }
        }

        match failed {
            Some(error) if matches.is_empty() => Err(error),
            _ => Ok(matches),
        }
    }

    /// The first `most` matches of `git` run with `args`, a `grep` that writes them with `-z`.
    fn grep_with(&self, args: &[&str], most: usize) -> Result<Vec<SearchMatch>> {
        let mut command = git_command(self.place(), Search::Here);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(Error::SpawnGit)?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let stderr = child.stderr.take().expect("stderr is piped");
        let (matches, stderr, capped) = std::thread::scope(|scope| {
            // git's message, read beside the matches so neither pipe fills while the other is
            // read; bounded, since only its first lines are shown. The rest is read and let go:
            // a pipe closed early would kill git with SIGPIPE at its next warning.
            let message = scope.spawn(move || read_stderr(stderr));

            let mut matches = Vec::new();
            let mut reader = io::BufReader::new(stdout);
            let mut line = Vec::new();
            let mut capped = false;

            // Streamed: a query that matches most of a large repository stops git at the
            // cap instead of holding all of its output first. Bound each line so a single
            // multi-MB minified line never allocates unbounded memory (matches truncate at 300
            // chars).
            loop {
                // Stdout no longer read: git is stopped, or it would block on a full pipe, and
                // the stderr thread wait for it for ever.
                let Ok((n, truncated)) = read_bounded_line(&mut reader, &mut line) else {
                    drop(child.kill());
                    break;
                };
                if n == 0 {
                    break;
                }
                // With `-z` the path is written as it is: a newline in it is not the record's
                // end, which comes after its three NULs.
                if !truncated && line.split(|&byte| byte == 0).nth(3).is_none() {
                    continue;
                }
                if let Some(found) = parse_grep_line(&line) {
                    matches.push(found);
                    if matches.len() >= most {
                        capped = true;
                        drop(child.kill());
                        break;
                    }
                }
                line.clear();
                if line.capacity() > 32 * 1024 {
                    line.shrink_to(16 * 1024);
                }
            }

            (matches, message.join().unwrap_or_default(), capped)
        });

        let status = child.wait().map_err(Error::SpawnGit)?;
        if capped || status.success() {
            return Ok(matches);
        }

        match status.code() {
            // Exit 1 with nothing said means zero matches.
            Some(1) if stderr.trim().is_empty() => Ok(Vec::new()),
            // What was typed, such as a regular expression git cannot read: the engineer's to
            // fix, so a 400 that shows git's words. Git ends every fatal error with 128 (a
            // corrupt or locked index too), so only one that names the query is the query's.
            Some(128) if names_the_query(&stderr) => {
                Err(Error::BadRequest(stderr.trim().to_owned()))
            }
            _ => Err(Error::Git {
                command: args.join(" "),
                stderr,
            }),
        }
    }

    /// All uncommitted changes in the working tree against `HEAD` (or against nothing when the
    /// repository has no commits yet), as the page reads them ([`PageDiff`]), or only those to
    /// `file` when given. An untracked file that is not ignored is a new file in it, unless git
    /// cannot snapshot the working tree: then only the changes to tracked files are, and the
    /// reply says so.
    ///
    /// # Errors
    ///
    /// [`Error::OutsideRepository`] as for [`Repo::read`], and the git errors.
    pub(crate) fn working_diff(&self, file: Option<&str>) -> Result<PageDiff> {
        self.working_diff_within(file, DiffLimits::PAGE)
    }

    /// [`Repo::working_diff`] within `limits`, which the tests make small.
    fn working_diff_within(&self, file: Option<&str>, limits: DiffLimits) -> Result<PageDiff> {
        if let Some(file) = file {
            self.check_path(file)?;
        }

        let file = file.map(|file| format!(":(literal){file}"));
        let before = match self.head()? {
            Some(head) => head,
            None => self.empty_tree()?,
        };
        let mut against = vec![before.as_str()];
        let after = match self.snapshot() {
            Ok(tree) => Some(tree),
            // One untracked item git cannot add (a file it may not read, a repository with no
            // commit) must not hide every other change: the files as they are, without it.
            Err(Error::Git { .. }) => None,
            Err(error) => return Err(error),
        };
        against.extend(after.as_deref());
        against.push("--");
        against.extend(file.as_deref());
        let diff = page_diff(self.place(), &against, limits)?;

        // The diff of one file git tracks is whole without the new ones.
        let new_files_left_out = after.is_none()
            && match file.as_deref() {
                Some(file) => git(self.place(), &["ls-files", "--", file])?.is_empty(),
                None => true,
            };

        Ok(PageDiff {
            new_files_left_out,
            ..diff
        })
    }

    /// The ignored folders of the working tree that are on disk, such as `target`,
    /// `node_modules` or `tests/e2e/node_modules`: paths from the root, without the trailing
    /// `/`. Every top-level one; below the top, only a folder named in [`NESTED_BUILD_FOLDERS`]
    /// (git lists one there when the folders above it are not ignored, a wholly ignored folder
    /// once, not what is in it). Files and symlinks are left out.
    ///
    /// git also lists a folder no rule ignores when everything in it is ignored (`logs/` that
    /// holds only `*.log` files, or `web/` that holds only `web/node_modules/`), so each folder
    /// is asked about by its own path ([`Repo::ignored_among`]) and kept only when git ignores
    /// the folder itself: a thread's build folders are moved to the trash from this list.
    ///
    /// # Errors
    ///
    /// The git error.
    pub(crate) fn ignored_folders(&self) -> Result<Vec<String>> {
        // Kept with the trailing `/` git wrote: a rule such as `target/` matches a folder only.
        let listed: Vec<String> = self
            .listed_ignored()?
            .into_iter()
            .filter(|entry| {
                entry.strip_suffix('/').is_some_and(|name| {
                    name.rsplit_once('/')
                        .is_none_or(|(_, last)| NESTED_BUILD_FOLDERS.contains(&last))
                        && fs::symlink_metadata(self.root.join(name))
                            .is_ok_and(|meta| meta.is_dir())
                })
            })
            .collect();
        let ignored = self.ignored_among(&listed);

        Ok(listed
            .into_iter()
            .filter(|entry| ignored.contains(entry))
            .map(|mut entry| {
                entry.pop();
                entry
            })
            .collect())
    }

    /// What the working tree holds that git ignores, as paths from the root: each file, and each
    /// folder a rule ignores, with a trailing `/`, once and not what is in it. A folder git lists
    /// only because all it holds is ignored (`sub/` with `sub/.env`) is looked into instead, so
    /// that each path names what a rule ignores.
    ///
    /// # Errors
    ///
    /// The git error. A folder that cannot be read is given as it is.
    pub(crate) fn ignored_entries(&self) -> Result<Vec<String>> {
        let mut found = Vec::new();
        let mut listed = self.listed_ignored()?;
        while !listed.is_empty() {
            let (folders, files): (Vec<String>, Vec<String>) =
                listed.drain(..).partition(|entry| entry.ends_with('/'));
            found.extend(files);

            let ignored = self.ignored_among(&folders);
            for folder in folders {
                if ignored.contains(&folder) {
                    found.push(folder);
                    continue;
                }
                match fs::read_dir(self.root.join(&folder)) {
                    Ok(entries) => listed.extend(entries.flatten().map(|entry| {
                        let end = if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                            "/"
                        } else {
                            ""
                        };
                        format!("{folder}{}{end}", entry.file_name().to_string_lossy())
                    })),
                    Err(_) => found.push(folder),
                }
            }
        }
        found.sort();
        // git may list a folder and what is in it both.
        found.dedup();

        Ok(found)
    }

    /// What `git ls-files` lists as ignored: each file, and each folder that holds nothing else,
    /// with a trailing `/`, whether or not a rule names it.
    fn listed_ignored(&self) -> Result<Vec<String>> {
        let list = git(
            self.place(),
            &[
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
            ],
        )?;

        Ok(list.split_terminator('\0').map(str::to_owned).collect())
    }

    /// The submodules commit `commit` names: the path of each, and the commit it is at.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when `commit` is not a hexadecimal object id, and the git error.
    pub(crate) fn submodules_at(&self, commit: &str) -> Result<Vec<(String, String)>> {
        check_object_id("commit", commit)?;

        let listed = git(
            self.place(),
            &["ls-tree", "-r", "-z", "--full-tree", commit],
        )?;

        // `<mode> <type> <object>\t<path>`. A submodule is mode 160000, a gitlink.
        Ok(listed
            .split_terminator('\0')
            .filter_map(|entry| entry.strip_prefix("160000 commit ")?.split_once('\t'))
            .map(|(commit, path)| (path.to_owned(), commit.to_owned()))
            .collect())
    }

    /// Whether this working tree's own copy of the submodule at `path` has `commit`. No when it
    /// is not checked out here, or cannot be asked.
    pub(crate) fn submodule_has(&self, path: &str, commit: &str) -> bool {
        let copy = self.root.join(path);

        // With no `.git` there, git would search up and answer for this repository instead.
        check_object_id("commit", commit).is_ok()
            && copy.join(".git").exists()
            && Self::open(&copy).is_ok_and(|copy| {
                let object = format!("{commit}^{{commit}}");
                git(copy.place(), &["cat-file", "-e", &object]).is_ok()
            })
    }

    /// Reads one file as text. `file` is a path relative to the root, as [`Repo::files`]
    /// returns it. A symlink inside the tree is followed, wherever it points: the reader sees
    /// what an editor would show.
    ///
    /// # Errors
    ///
    /// [`Error::OutsideRepository`] for a path not written as git writes it (one that leaves
    /// the root, is absolute, or has an empty, `.` or `..` name), [`Error::FileTooLarge`]
    /// above [`MAX_READ`] bytes, and [`Error::Read`] when the file cannot be read as UTF-8
    /// text.
    pub(crate) fn read(&self, file: &str) -> Result<String> {
        self.read_with_stamp(file).map(|(text, _)| text)
    }

    /// Reads one file as text and returns its [`FileStamp`] from the already-open file
    /// descriptor when it is a regular file, avoiding extra `stat` syscalls.
    pub(crate) fn read_with_stamp(&self, file: &str) -> Result<(String, Option<FileStamp>)> {
        let path = self.inside(file)?;
        Self::read_inside_with_stamp(path)
    }

    /// Reads an already-validated repository path (from [`Repo::inside`]), returning its text
    /// and open-fd [`FileStamp`] without repeating `fs::canonicalize`.
    pub(crate) fn read_inside_with_stamp(path: PathBuf) -> Result<(String, Option<FileStamp>)> {
        // A named pipe (or a link to one) would hold the open until something writes to it,
        // and the page worker with it: only a file or a folder (refused as one below) is
        // opened. A device or socket is no text to show either.
        if let Ok(meta) = fs::metadata(&path)
            && !meta.is_file()
            && !meta.is_dir()
        {
            return Err(Error::Read {
                path,
                source: io::Error::new(io::ErrorKind::InvalidData, "not a regular file"),
            });
        }

        let opened = File::open(&path).map_err(|source| Error::Read {
            path: path.clone(),
            source,
        })?;

        // Check size from the already-open fd before reading so oversized regular files are
        // rejected without reading 20 MB, and valid files allocate once instead of doubling.
        let mut capacity = 0usize;
        let mut stamp = None;
        if let Ok(meta) = opened.metadata()
            && meta.is_file()
        {
            if meta.len() > MAX_READ {
                return Err(Error::FileTooLarge {
                    path,
                    bytes: meta.len(),
                });
            }
            stamp = FileStamp::of(&meta);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "meta.len() <= MAX_READ (20 MB), which always fits in usize"
            )]
            {
                capacity = meta.len() as usize;
            }
        }

        // At most one byte past the limit is read, so a file that grows after `fstat` (or a
        // special file) is still refused without reading more than that. Bytes, then text: the
        // limit can cut a character in two, and a large file must be refused as large, not as
        // "not text".
        let mut bytes = Vec::with_capacity(capacity);

        match opened.take(MAX_READ + 1).read_to_end(&mut bytes) {
            Ok(read) if read as u64 > MAX_READ => {
                // The size on disk says how far past the limit it is, and one past the limit is
                // the floor: the file may have shrunk, or vanished, since it was read.
                let bytes = fs::metadata(&path)
                    .map_or(0, |metadata| metadata.len())
                    .max(MAX_READ + 1);
                Err(Error::FileTooLarge { path, bytes })
            }
            Ok(_) => {
                let text = String::from_utf8(bytes).map_err(|error| Error::Read {
                    path,
                    source: io::Error::new(io::ErrorKind::InvalidData, error.utf8_error()),
                })?;
                Ok((text, stamp))
            }
            Err(source) => Err(Error::Read { path, source }),
        }
    }

    /// Reads multiple files as commit `commit` holds them in a single `git cat-file --batch`
    /// subprocess, returning a map from path to UTF-8 text for every valid blob within
    /// [`MAX_READ`]. Missing, non-blob, oversized, or non-UTF-8 entries are omitted.
    pub(crate) fn read_many_at(&self, commit: &str, paths: &[&str]) -> HashMap<String, String> {
        let mut results = HashMap::new();
        if paths.is_empty() || check_object_id("commit", commit).is_err() {
            return results;
        }

        let valid_paths: Vec<&str> = paths
            .iter()
            .copied()
            .filter(|file| !file.contains(['\n', '\r', '\0']) && is_plain_repo_path(file))
            .collect();
        if valid_paths.is_empty() {
            return results;
        }

        let Ok(mut child) = git_command(self.place(), Search::Here)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return results;
        };
        let mut stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");

        // Write all object specs on a scoped thread so large batches never deadlock on pipe
        // buffers while the main thread drains stdout.
        let valid_slice = valid_paths.as_slice();
        std::thread::scope(|scope| {
            use std::io::BufRead as _;

            scope.spawn(move || {
                use std::io::Write as _;
                let mut writer = io::BufWriter::new(&mut stdin);
                for file in valid_slice {
                    if writeln!(writer, "{commit}:{file}").is_err() {
                        break;
                    }
                }
                drop(writer.flush());
            });

            let mut reader = io::BufReader::new(stdout);
            let mut header = String::new();
            for &file in valid_slice {
                header.clear();
                let Ok(read) = reader.read_line(&mut header) else {
                    break;
                };
                if read == 0 {
                    break;
                }
                let trimmed = header.trim_end_matches(['\r', '\n']);
                // `<oid> <type> <size>` for existing objects; `<spec> missing` otherwise.
                // Require exactly 3 tokens, a hex oid, and a known git object type so a missing
                // path containing spaces (e.g. `HEAD:foo blob 10 missing`) can never be misparsed.
                let mut parts = trimmed.split_whitespace();
                let (Some(oid), Some(kind), Some(size_str), None) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                else {
                    continue;
                };
                if !oid.bytes().all(|b| b.is_ascii_hexdigit())
                    || !matches!(kind, "blob" | "tree" | "commit" | "tag")
                {
                    continue;
                }
                let Ok(size) = size_str.parse::<u64>() else {
                    continue;
                };
                if kind == "blob" && size <= MAX_READ {
                    #[expect(
                        clippy::cast_possible_truncation,
                        reason = "size <= MAX_READ (20 MB), which always fits in usize"
                    )]
                    let len = size as usize;
                    let mut buf = vec![0u8; len];
                    if reader.read_exact(&mut buf).is_err() {
                        break;
                    }
                    // Consume the trailing LF that `git cat-file --batch` writes after each object.
                    let mut lf = [0u8; 1];
                    if reader.read_exact(&mut lf).is_err() {
                        break;
                    }
                    if let Ok(text) = String::from_utf8(buf) {
                        results.insert(file.to_owned(), text);
                    }
                } else {
                    // Skip oversized or non-blob payloads plus the trailing LF without allocating
                    // the whole payload.
                    let to_skip = size.saturating_add(1);
                    if io::copy(&mut reader.by_ref().take(to_skip), &mut io::sink()).is_err() {
                        break;
                    }
                }
            }
        });

        drop(child.wait());

        results
    }

    /// What `path` is in the working tree now: a file, a folder, or `None` when nothing is
    /// there or it is neither (a socket, a FIFO). An `lstat`, after [`Repo::inside`] resolves
    /// the path; reads no file.
    ///
    /// A symlink at `path` is a file, wherever else it points, and is not followed: git tracks
    /// the link itself, so [`Repo::files`] lists it and the file list shows it as a file, even
    /// when it points at a folder. One that resolves into git's own files is refused, as
    /// [`Repo::inside`] refuses it. A symlink earlier in `path` is followed, as for
    /// [`Repo::read`].
    ///
    /// An `lstat` that fails for another reason (no permission to look) also gives `None`: a
    /// note's caller can only say "not a file or folder" either way, and no error variant
    /// names a failed look at a path that may be a folder.
    ///
    /// # Errors
    ///
    /// [`Error::OutsideRepository`] for a path not written as git writes it, as for
    /// [`Repo::read`].
    pub(crate) fn kind(&self, path: &str) -> Result<Option<PathKind>> {
        let full = self.inside(path)?;
        Ok(match fs::symlink_metadata(full) {
            Ok(metadata) if metadata.is_file() || metadata.is_symlink() => Some(PathKind::File),
            Ok(metadata) if metadata.is_dir() => Some(PathKind::Folder),
            _ => None,
        })
    }

    /// Checks that `path` is written as git writes paths, as [`Repo::read`] does: it need not
    /// exist. One that does is resolved (a `realpath`), as a link may lead into git's own
    /// files.
    ///
    /// # Errors
    ///
    /// [`Error::OutsideRepository`] when it is not, or it resolves into git's own files.
    pub(crate) fn check_path(&self, path: &str) -> Result<()> {
        self.inside(path).map(drop)
    }

    /// `file` on disk, once it is known to name something inside the root.
    ///
    /// The path comes from the page. It must be written as git writes paths: names joined by
    /// single `/`, none of them `.` or `..`, with no leading or trailing `/`. So it cannot
    /// climb above the root or be absolute, and each file or folder has one spelling, the one
    /// a note stores and a prompt shows. No name is `.git` in any case (the file system is
    /// not case-sensitive): git's own files, such as a remote's address with its token in
    /// `.git/config`, are no part of the repository's files. Nor is a link that resolves into
    /// them, though other links are followed wherever they point.
    pub(crate) fn inside(&self, file: &str) -> Result<PathBuf> {
        if !is_plain_repo_path(file) {
            return Err(Error::OutsideRepository {
                path: file.to_owned(),
            });
        }
        let full = self.root.join(file);
        // A link (or an unusual non-`.git` gitdir inside the working tree) may resolve into git's
        // own files: always verify `is_git_files` once canonicalized.
        if let Ok(real) = fs::canonicalize(&full)
            && self.is_git_files(&real)
        {
            return Err(Error::OutsideRepository {
                path: file.to_owned(),
            });
        }

        Ok(full)
    }

    /// Whether `real`, a resolved path, is in this working tree's git directory or the one
    /// every worktree shares. Canonical paths are cached once successfully resolved (never
    /// pinning a transient error as `None`).
    fn is_git_files(&self, real: &Path) -> bool {
        let under_cached = |cell: &std::sync::OnceLock<PathBuf>, dir: &Path| {
            if let Some(cached) = cell.get() {
                return real.starts_with(cached);
            }
            if let Ok(resolved) = fs::canonicalize(dir) {
                let inside = real.starts_with(&resolved);
                drop(cell.set(resolved));
                return inside;
            }
            false
        };
        under_cached(&self.canonical_git_dir, &self.git_dir)
            || self
                .common_dir()
                .is_ok_and(|dir| under_cached(&self.canonical_common_dir, dir))
    }
}

fn is_plain_repo_path(file: &str) -> bool {
    !file.is_empty()
        && file.split('/').all(|name| {
            !name.is_empty() && name != "." && name != ".." && !name.eq_ignore_ascii_case(".git")
        })
}

/// The listing of the tracked files that [`parse_tracked_files`] reads.
const TRACKED_ARGS: [&str; 4] = ["ls-files", "-z", "--stage", "-t"];

/// The tracked files on disk, from the output of git run with [`TRACKED_ARGS`].
fn parse_tracked_files(root: &Path, tracked: &str) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for entry in tracked.split_terminator('\0') {
        // `<tag> <mode> <object> <stage>\t<path>`. A submodule is mode 160000, a gitlink.
        // Tag `S` is skip-worktree: a file outside a sparse checkout, which is not on disk, or
        // one hidden from `git status` by `update-index --skip-worktree`, which is. Only `S`
        // entries cost a look at the disk.
        let Some((fields, path)) = entry.split_once('\t') else {
            return Err(Error::Git {
                command: TRACKED_ARGS.join(" "),
                // git exited successfully and wrote nothing to stderr; this field then says
                // what was wrong with its output instead.
                stderr: format!("(no error output, but an entry without a tab: {entry:?})"),
            });
        };
        let mut fields = fields.split(' ');
        let (tag, mode) = (fields.next(), fields.next());
        let gone = tag == Some("S") && fs::symlink_metadata(root.join(path)).is_err();
        if !gone && mode != Some("160000") {
            files.push(path.to_owned());
        }
    }
    Ok(files)
}

/// A path that differs between two commits, and how ([`Repo::changed_paths`]).
#[derive(Debug)]
pub(crate) struct ChangedPath {
    pub(crate) change: Change,
    /// Relative to the root, as git writes it.
    pub(crate) path: String,
}

/// How a path changed between two commits: git's `--name-status` letters `A`, `D`, `M`, `T`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Added,
    Deleted,
    Modified,
    /// A file became a symlink or a submodule, or the other way round.
    TypeChanged,
}

/// What a path in the working tree is, as [`Repo::kind`] finds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathKind {
    File,
    Folder,
}

impl fmt::Display for PathKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::File => "file",
            Self::Folder => "folder",
        })
    }
}

#[cfg(test)]
impl Repo {
    /// How many times [`Repo::snapshot`] started copying the real index.
    pub(crate) fn index_copies(&self) -> u64 {
        self.copies.load(Ordering::Relaxed)
    }
}

/// Whether `dir` is the home folder or the root of the disk, after resolving links.
fn is_home_or_root(dir: &Path) -> bool {
    let Ok(dir) = dir.canonicalize() else {
        return false;
    };
    let home = std::env::var_os("HOME").and_then(|home| Path::new(&home).canonicalize().ok());
    dir.parent().is_none() || home.is_some_and(|home| home == dir)
}

/// The repository name in the git remote `url`, read as hippius-mem reads it, so Postil's
/// recalls name the repository its agents' notes are kept under: `normalize_remote` and
/// `resolve_profile` in hippius-mem at db9261b (`hippius-mem/src/resolver.rs`,
/// `hippius-mem/src/main.rs`), which take the last segment of `host/org/.../repo` once one trailing
/// `.git` and any trailing `/` are gone. Its three shapes: `https://host/org/repo`,
/// `ssh://user@host:22/org/repo` and the scp-like `user@host:org/repo`. `None` for a path with
/// fewer than two segments (an org alone), a local path, or a one-character host (a Windows drive
/// letter).
fn memory_repo_name(url: &str) -> Option<&str> {
    let url = url.trim();
    // `://` first, so the scheme's colon is never read as the scp-like form's.
    let (authority, path) = match url.split_once("://") {
        Some((_scheme, after)) => after.split_once('/')?,
        None => url.split_once(':')?,
    };
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split_once(':').map_or(host, |(bare, _port)| bare);
    if host.len() < 2 {
        return None;
    }

    let path = path.trim_end_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let mut segments = path.split('/').filter(|segment| !segment.is_empty());
    // The org; the name is the last segment after it.
    segments.next()?;

    segments.next_back()
}

/// Checks that `id`, a `kind` of object ("commit", "snapshot") from a run log or a request,
/// is a hexadecimal git object id, so neither a name git would resolve some other way nor a
/// leading `-` read as an option reaches git.
///
/// # Errors
///
/// [`Error::BadRequest`] naming the id when it is not one.
fn check_object_id(kind: &str, id: &str) -> Result<()> {
    if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::BadRequest(format!(
            "{kind} {id:?}: expected a git object id"
        )));
    }
    Ok(())
}

mod diff;
mod git;
mod kept;
#[cfg(test)]
use diff::{DIFF_CHUNK, DiffFilter};
use diff::{page_diff, read_stderr};
use git::{
    Place, RemovedOnDrop, Search, both, git, git_command, output_of, output_within,
    parse_grep_line, read_bounded_line, rev_parse_path, rev_parse_root_and_git_dir, run_git,
    run_git_bytes, run_git_with, status_code, status_entries, without_hooks,
};

#[cfg(test)]
mod tests;
