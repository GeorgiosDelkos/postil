//! Reading a repository by running the `git` binary.
//!
//! No git library is linked: the app needs a file list, a branch name, snapshots of the
//! working tree and the diffs between them, and `git` already knows the ignore rules.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::SystemTime;

use crate::error::{Error, Result};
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

/// A git working tree on disk.
#[derive(Debug)]
pub(crate) struct Repo {
    /// The top-level directory of the working tree.
    root: PathBuf,
    /// This working tree's git directory: `.git`, or `.git/worktrees/<name>` for a linked
    /// worktree, so each worktree keeps its own notes.
    git_dir: PathBuf,
    /// Held while a snapshot writes its index ([`Repo::snapshot`]): a run's snapshot and the
    /// changes view's may come at once.
    snapshotting: Mutex<()>,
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
            snapshotting: Mutex::new(()),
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
        let url = git(&self.root, &["remote", "get-url", "origin"]).ok();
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
        let branch = git(&self.root, &["branch", "--show-current"])?;
        Ok(branch.trim_end().to_owned())
    }

    /// Every tracked file and every untracked file that is not ignored, sorted, relative to
    /// the root. Repositories inside the working tree are left out, a submodule as well as an
    /// untracked one: they are directories, not files to open, and their files are not this
    /// repository's. So are tracked files git keeps off the disk, those outside a sparse
    /// checkout.
    ///
    /// Concurrent callers share a single in-flight pair of `git ls-files` calls.
    pub(crate) fn files(&self) -> Result<Vec<String>> {
        self.files_in_flight.get(|| self.files_uncached())
    }

    fn files_uncached(&self) -> Result<Vec<String>> {
        let untracked_args = ["ls-files", "-z", "--others", "--exclude-standard"];
        let (tracked, untracked) = std::thread::scope(|scope| {
            let untracked_handle = scope.spawn(|| git(&self.root, &untracked_args));
            let tracked = git(&self.root, &TRACKED_ARGS);
            let untracked = untracked_handle
                .join()
                .expect("git ls-files worker does not panic");
            (tracked, untracked)
        });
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
        let (tracked, status_raw) = std::thread::scope(|scope| {
            let status_handle = scope.spawn(|| git(&self.root, &status_args));
            let tracked = git(&self.root, &TRACKED_ARGS);
            let status_raw = status_handle
                .join()
                .expect("git status worker does not panic");
            (tracked, status_raw)
        });
        let tracked = tracked?;
        let Ok(raw) = status_raw else {
            return Ok((self.files()?, HashMap::new()));
        };
        let mut files = parse_tracked_files(&self.root, &tracked)?;
        let mut map = HashMap::new();
        for (xy, path, _) in status_entries(&raw) {
            if path.is_empty() {
                continue;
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
        let listed =
            git(&self.root, &["ls-tree", "-r", "-z", "--full-tree", commit]).map_err(|error| {
                // Asked only once listing failed: a commit gone (a history rewritten, or one
                // pruned) is the caller's to report as missing, not a git failure. Only git's
                // own answer that it has no such object says so: one that could not be asked
                // (git did not start), or a repository git cannot read (its `.git` deleted, its
                // objects unreadable), keeps the listing's error.
                let present = git(
                    &self.root,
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
        if !index.exists() || self.ignored_differ(&index) {
            self.copy_index(&index)?;
        }
        // `--sparse`: a file written outside a sparse checkout's patterns is the run's work
        // too, which git otherwise refuses to add. No hook runs (`post-index-change`): this
        // index is Postil's, not the engineer's.
        let add = ["-c", "core.hooksPath=/dev/null", "add", "--all", "--sparse"];
        let tree = run_git(&self.root, Some(&index), &add)
            .and_then(|_| run_git(&self.root, Some(&index), &["write-tree"]));
        // An index git cannot use would fail every later snapshot too. One another window's
        // snapshot holds git's lock on is not that: copied again, every untracked file would be
        // hashed again in full.
        let unusable = matches!(
            &tree,
            Err(Error::Git { stderr, .. }) if !stderr.contains("index.lock")
        );
        if unusable {
            drop(fs::remove_file(&index));
        }
        Ok(tree?.trim_end().to_owned())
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
    fn ignored_differ(&self, index: &Path) -> bool {
        let args = [
            "ls-files",
            "-z",
            "--cached",
            "--ignored",
            "--exclude-standard",
        ];
        let (ours_raw, real_raw) = std::thread::scope(|scope| {
            let real_handle = scope.spawn(|| run_git(&self.root, None, &args).ok());
            let ours = run_git(&self.root, Some(index), &args).ok();
            let real = real_handle
                .join()
                .expect("git ls-files worker does not panic");
            (ours, real)
        });
        match (ours_raw, real_raw) {
            (Some(ours), Some(real)) => {
                // Fast path: raw outputs match (most commonly both empty), no HashSet needed.
                if ours == real {
                    return false;
                }
                // During a merge conflict a path is listed once per stage.
                let ours: HashSet<&str> = ours.split_terminator('\0').collect();
                let real: HashSet<&str> = real.split_terminator('\0').collect();
                ours.symmetric_difference(&real)
                    .any(|path| self.root.join(path).symlink_metadata().is_ok())
            }
            // The real index unreadable: the copy then says why.
            _ => true,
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
        page_diff(&self.root, &[before, after, "--"], DiffLimits::PAGE)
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
        if matches!(candidate.len(), 40 | 64)
            && candidate
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        {
            Some(candidate)
        } else {
            None
        }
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
        let mut args = vec![
            OsStr::new("-c"),
            OsStr::new("core.hooksPath=/dev/null"),
            OsStr::new("-c"),
            OsStr::new("worktree.useRelativePaths=false"),
            OsStr::new("worktree"),
            OsStr::new("add"),
            OsStr::new("--quiet"),
            OsStr::new("--lock"),
            OsStr::new("--reason"),
            OsStr::new("Postil's worktree of a thread: end the thread in Postil to remove it"),
        ];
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
        }
        run_git_with(&self.root, Search::Here, None, &args, None).map(drop)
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
                // `gitdir` holds the worktree's `.git` path as `git worktree add` wrote it.
                let wanted = path.join(".git");
                let named = |record: &PathBuf| {
                    fs::read_to_string(record.join("gitdir"))
                        .is_ok_and(|gitdir| Path::new(gitdir.trim_end_matches('\n')) == wanted)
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
        let remotes = git(&self.root, &["remote"])?;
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
        match git(&self.root, &["config", "--get", key]) {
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
        let log = git(&self.root, &[&log[..], &[&range, "--"]].concat())?;
        Ok(log.lines().map(str::to_owned).collect())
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
    /// # Errors
    ///
    /// The git error, such as a non-fast-forward rejection or missing credential.
    pub(crate) fn push_commit_to(
        &self,
        remote: &str,
        commit: &str,
        remote_branch: &str,
        search_path: &OsStr,
    ) -> Result<()> {
        let refspec = format!("{commit}:refs/heads/{remote_branch}");
        let args = ["push", "--quiet", remote, refspec.as_str()].map(OsStr::new);
        let mut command = git_command(&self.root, Search::Here);
        command.args(args).env("PATH", search_path);
        output_of(command, &args, None).map(drop)
    }

    /// The branch `remote`'s HEAD names, as the last clone or `git remote set-head` recorded
    /// it (`refs/remotes/<remote>/HEAD`): its default branch. `None` when none is recorded.
    pub(crate) fn remote_head(&self, remote: &str) -> Option<String> {
        let head = format!("refs/remotes/{remote}/HEAD");
        let target = git(&self.root, &["symbolic-ref", "--quiet", &head]).ok()?;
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
        let remotes = git(&self.root, &["remote"])?;
        let mut first: Option<String> = None;
        for line in remotes.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if line == "origin" {
                return Ok(Some("origin".to_owned()));
            }
            if first.is_none() {
                first = Some(line.to_owned());
            }
        }
        Ok(first)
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
        let refspec = format!("+pull/{number}/head:{local_ref}");
        let args = [
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--quiet",
            remote,
            refspec.as_str(),
        ]
        .map(OsStr::new);
        let mut command = git_command(&self.root, Search::Here);
        command
            .args(args)
            .env("PATH", search_path)
            .env("GIT_TERMINAL_PROMPT", "0");
        drop(output_of(command, &args, None)?);
        self.ref_commit(&local_ref)?.ok_or_else(|| Error::Git {
            command: format!("git fetch {remote} {refspec}"),
            stderr: format!("{local_ref} did not resolve to a commit"),
        })
    }

    /// The commit the full ref name `name` (or `HEAD`) resolves to, or `None` when it names
    /// nothing.
    fn ref_commit(&self, name: &str) -> Result<Option<String>> {
        let name = format!("{name}^{{commit}}");
        match git(&self.root, &["rev-parse", "--verify", "--quiet", &name]) {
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
            &self.root,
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
        let listed = git(&self.root, &args)?;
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
        let listed = match run_git_with(&self.root, Search::Here, None, &args, Some(&input)) {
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
        let no_hooks = ["-c", "core.hooksPath=/dev/null"];
        let checkout = ["checkout", "--quiet", "--force", "-B", branch, commit];
        git(&self.root, &[&no_hooks[..], &checkout[..]].concat())?;
        // Forced twice: a repository an agent cloned inside the worktree goes too.
        let clean = ["clean", "-d", "--force", "--force", "--quiet"];
        git(&self.root, &[&no_hooks[..], &clean[..]].concat()).map(drop)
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
        let line = git(&self.root, &["for-each-ref", format, &name])?;
        let Some((at, checked_out)) = line.trim_end_matches('\n').split_once(' ') else {
            return Ok(());
        };
        if at != expected || !checked_out.is_empty() {
            // Kept.
            return Ok(());
        }
        match git(&self.root, &["update-ref", "-d", &name, expected]) {
            Ok(_) => Ok(()),
            // Refused: when the branch moved between the two calls, it is kept, which is the
            // point; any other failure is git's to report.
            Err(error) => {
                let now = git(&self.root, &["rev-parse", "--verify", "--quiet", &name]);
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
        let args = [
            "-c",
            "core.hooksPath=/dev/null",
            "submodule",
            "update",
            "--init",
            "--quiet",
        ];
        git(&self.root, &args).map(drop)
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
        let status = run_git(
            &self.root,
            None,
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
        let status = run_git(
            &self.root,
            None,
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
    /// (`--cleanup=verbatim`, so a note's line starting with `#` stays). It is not signed: it
    /// runs on the page's request thread or an agent's reader thread, where a signer asking for
    /// a passphrase would stall every request or the run, and it is Postil's snapshot, not the
    /// engineer's commit. The author follows the git config.
    ///
    /// # Errors
    ///
    /// The git errors, such as a missing `user.name`, or a working tree with no commit.
    pub(crate) fn commit_all(&self, message: &str) -> Result<String> {
        // No hooks: writing the index runs `post-index-change`. `--sparse` (git 2.34): in a
        // worktree with a sparse checkout, which it takes from the engineer's, a file the agent
        // writes outside the patterns is refused without it ("outside of your sparse-checkout
        // definition"), and every later commit of the thread fails with it.
        git(
            &self.root,
            &["-c", "core.hooksPath=/dev/null", "add", "--all", "--sparse"],
        )?;
        // What was staged, not what `git status` lists: a submodule or a repository inside
        // the worktree with changes of its own is listed, but `git add` stages nothing for it,
        // and a commit of nothing fails. `diff --cached --quiet` exits 1 when there is any.
        let staged = git(&self.root, &["diff", "--cached", "--quiet"]).is_err();
        if staged {
            git(
                &self.root,
                &[
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "commit.gpgSign=false",
                    "commit",
                    "--quiet",
                    "--no-verify",
                    "--cleanup=verbatim",
                    "--message",
                    message,
                ],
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
        check_object_id("commit", from)?;
        check_object_id("commit", to)?;
        run_git_bytes(
            &self.root,
            None,
            &[
                "-c",
                "core.quotePath=false",
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--binary",
                "--find-renames",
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

    /// Applies `patch` ([`Repo::patch`]) to the working tree's files, leaving the index
    /// alone. All or nothing: git refuses the whole patch when any part of it does not fit,
    /// and then nothing changes. An empty patch changes nothing.
    ///
    /// # Errors
    ///
    /// The git error, naming each file that does not fit.
    pub(crate) fn apply(&self, patch: &[u8]) -> Result<()> {
        if patch.is_empty() {
            return Ok(());
        }
        let args = ["apply", "--whitespace=nowarn", "-"].map(OsStr::new);
        run_git_with(&self.root, Search::Here, None, &args, Some(patch)).map(drop)
    }

    /// Applies `patch` with `git apply --3way`, so a hunk that overlaps the engineer's own
    /// edits is merged, with conflict markers where it clashes, instead of refusing the whole
    /// patch. Returns `Ok(())` both when the patch applies cleanly and when git writes conflict
    /// markers into the working tree; `Err` only when git applied nothing.
    ///
    /// `--3way` stages what it applies, and wants each file it patches to match the index: it
    /// runs through an index of Postil's own instead, the engineer's with every tracked change
    /// of the working tree added, which is deleted after. The engineer's index is left as it
    /// was, and unstaged edits are what the patch merges into.
    ///
    /// # Errors
    ///
    /// [`Error::CopyIndex`] when the index cannot be copied; [`Error::ReadWorkingTree`] when
    /// the working tree's tracked changes cannot be added to it; the git error when git cannot
    /// apply or 3-way merge the patch.
    pub(crate) fn apply_three_way(&self, patch: &[u8]) -> Result<()> {
        // A unique name only: two windows may apply at once.
        static APPLIES: AtomicU64 = AtomicU64::new(0);
        if patch.is_empty() {
            return Ok(());
        }
        let index = self.postil_dir().join("apply").join(format!(
            "{}.{}.index",
            std::process::id(),
            APPLIES.fetch_add(1, Ordering::Relaxed)
        ));
        let _removed = RemovedOnDrop(index.clone());
        self.copy_index(&index)?;
        // Told apart from the apply's own failure: a tracked file git cannot read here is no
        // conflict of the patch's.
        let no_hooks = ["-c", "core.hooksPath=/dev/null"];
        let add = [&no_hooks[..], &["add", "--update"]].concat();
        run_git(&self.root, Some(&index), &add).map_err(|error| match error {
            Error::Git { stderr, .. } => Error::ReadWorkingTree { stderr },
            error => error,
        })?;
        let args = [
            "-c",
            "core.hooksPath=/dev/null",
            "apply",
            "--3way",
            "--whitespace=nowarn",
            "-",
        ]
        .map(OsStr::new);
        match run_git_with(&self.root, Search::Here, Some(&index), &args, Some(patch)) {
            Ok(_) => Ok(()),
            Err(Error::Git { stderr, .. }) if stderr.contains("with conflicts") => Ok(()),
            Err(error) => Err(error),
        }
    }

    /// Searches tracked files in the repository with `git grep`, returning up to
    /// [`MAX_SEARCH_MATCHES`] matches.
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
        let mut args: Vec<&str> = vec!["grep", "-z", "-n", "--column", "-I", "--no-color"];
        if !case_sensitive {
            args.push("--ignore-case");
        }
        if regex {
            args.push("--extended-regexp");
        } else {
            args.push("--fixed-strings");
        }
        args.push("-e");
        args.push(query);
        if let Some(glob) = path_glob.map(str::trim).filter(|g| !g.is_empty()) {
            args.push("--");
            args.push(glob);
        }
        let mut command = git_command(&self.root, Search::Here);
        command
            .args(&args)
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
                    if matches.len() >= MAX_SEARCH_MATCHES {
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

    /// All uncommitted changes in the working tree against `HEAD` (or the index when the
    /// repository has no commits yet), as the page reads them ([`PageDiff`]). Untracked files
    /// are not in it.
    ///
    /// # Errors
    ///
    /// The git errors.
    pub(crate) fn working_diff(&self) -> Result<PageDiff> {
        self.working_diff_within(DiffLimits::PAGE)
    }

    /// [`Repo::working_diff`] within `limits`, which the tests make small.
    fn working_diff_within(&self, limits: DiffLimits) -> Result<PageDiff> {
        // `--`: a file named `HEAD` (or `head`, the file system ignoring case) is no revision.
        let against: &[&str] = if self.head()?.is_some() {
            &["HEAD", "--"]
        } else {
            &["--"]
        };
        page_diff(&self.root, against, limits)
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
        let list = run_git(
            &self.root,
            None,
            &[
                "ls-files",
                "-z",
                "--others",
                "--ignored",
                "--exclude-standard",
                "--directory",
            ],
        )?;
        // Kept with the trailing `/` git wrote: a rule such as `target/` matches a folder only.
        let listed: Vec<String> = list
            .split_terminator('\0')
            .filter(|entry| {
                entry.strip_suffix('/').is_some_and(|name| {
                    name.rsplit_once('/')
                        .is_none_or(|(_, last)| NESTED_BUILD_FOLDERS.contains(&last))
                        && fs::symlink_metadata(self.root.join(name))
                            .is_ok_and(|meta| meta.is_dir())
                })
            })
            .map(str::to_owned)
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
        let Ok(mut child) = git_command(&self.root, Search::Here)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return results;
        };
        let Some(mut stdin) = child.stdin.take() else {
            drop(child.kill());
            drop(child.wait());
            return results;
        };
        let Some(stdout) = child.stdout.take() else {
            drop(child.kill());
            drop(child.wait());
            return results;
        };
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
        // A link may lead into git's own files all the same (`x -> .git`, committed in a
        // clone). Only a path whose real place differs from its name is looked into further.
        if let Ok(real) = fs::canonicalize(&full)
            && real != full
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

/// Reads git's error output: its first 64 KiB, which is all a message shows, and the rest let
/// go. Read to the end, not closed early, which would kill git with `SIGPIPE` at its next
/// warning; and beside stdout, on a thread of its own, so neither pipe fills while the other
/// is read (`git diff` can print a warning for every file).
fn read_stderr(mut stderr: std::process::ChildStderr) -> String {
    let mut text = Vec::new();
    drop((&mut stderr).take(64 * 1024).read_to_end(&mut text));
    drop(io::copy(&mut stderr, &mut io::sink()));
    String::from_utf8_lossy(&text).into_owned()
}

/// Runs `git diff` in the page's format ([`PAGE_DIFF`]) on `revisions` in `dir`, and reads it
/// within `limits` ([`PageDiff`]). One git process whatever the size: its output is read to
/// the end and what is over the bounds let go as it passes ([`DiffFilter`]), so nothing is
/// held but what the reply carries, and no file is diffed twice. Past `limits.read` it is
/// read no further.
fn page_diff(dir: &Path, revisions: &[&str], limits: DiffLimits) -> Result<PageDiff> {
    let args = [PAGE_DIFF.as_slice(), revisions].concat();
    let mut child = git_command(dir, Search::Here)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(Error::SpawnGit)?;
    let stdout = child.stdout.take().expect("stdout is piped above");
    let stderr = child.stderr.take().expect("stderr is piped above");
    let mut filter = DiffFilter::new(limits);
    let (read, stderr) = std::thread::scope(|scope| {
        let message = scope.spawn(move || read_stderr(stderr));
        // The pipe is closed once read (`read` owns it): after a failed read git ends at its
        // next write (`SIGPIPE`), and the stderr thread, which waits for it to end, with it.
        let read = filter.read(io::BufReader::with_capacity(DIFF_CHUNK, stdout));
        (read, message.join().unwrap_or_default())
    });
    let status = child.wait().map_err(Error::SpawnGit)?;
    let command = args.join(" ");
    // Stopped at the bound, git ended at a write to the closed pipe: that is no failure.
    if filter.cut_short {
        return Ok(filter.finish());
    }
    if let Err(source) = read {
        return Err(Error::Git {
            command,
            stderr: format!("its output could not be read: {source}"),
        });
    }
    if !status.success() {
        return Err(Error::Git { command, stderr });
    }
    Ok(filter.finish())
}

/// The most of one line of a diff read at a time, in bytes: a longer line (a minified file's)
/// passes in pieces, so a line of any length is not held to be let go.
const DIFF_CHUNK: usize = 64 * 1024;

/// Reads `git diff`'s output into a [`PageDiff`] within its [`DiffLimits`].
///
/// While the whole diff fits `total`, everything is kept. From the moment it does not, a
/// file keeps its hunks only when its own diff is within `file` and the patch stays within
/// `total` with it; the files already read are held to the same bound then
/// ([`DiffFilter::drop_large`]). A file that loses its hunks keeps its header lines, which
/// are small and say what the page needs of it (its path, new or deleted, binary), and its
/// lines are counted as they pass. The headers are kept whatever they add up to, as a
/// listing of the files is not bounded either.
struct DiffFilter {
    limits: DiffLimits,
    /// The patch kept so far.
    patch: Vec<u8>,
    /// The `diff --git` headers read so far.
    files: usize,
    /// The file being read, once the first header came.
    current: Option<DiffFile>,
    /// The files read whole, each where its text ends in `patch`, one after the other:
    /// filled only until the diff goes over `total`, which is when they are looked at again.
    whole: Vec<DiffFile>,
    /// Whether the diff went over `total`.
    over: bool,
    too_large: Vec<TooLarge>,
    /// The bytes of output read so far.
    seen: u64,
    /// Whether the reading stopped at `read`, before the output ended.
    cut_short: bool,
}

/// A file of the diff a [`DiffFilter`] reads.
#[derive(Debug, Clone, Copy)]
struct DiffFile {
    /// Its place among the files, from 0.
    index: usize,
    /// Where its text starts in the patch.
    start: usize,
    /// Where its first hunk starts in the patch: `None` before one came. A binary file, or
    /// one whose mode alone changed, has none.
    hunks: Option<usize>,
    /// Where its text ends in the patch, once read whole.
    end: usize,
    /// Whether its hunks were dropped, and the rest of them is passed over.
    cut: bool,
    added: u64,
    removed: u64,
}

impl DiffFile {
    /// This file as one too large to show.
    fn too_large(&self) -> TooLarge {
        TooLarge {
            file: self.index,
            added: self.added,
            removed: self.removed,
        }
    }
}

impl DiffFilter {
    fn new(limits: DiffLimits) -> Self {
        Self {
            limits,
            patch: Vec::new(),
            files: 0,
            current: None,
            whole: Vec::new(),
            over: false,
            too_large: Vec::new(),
            seen: 0,
            cut_short: false,
        }
    }

    /// Reads `output` to its end, or as far as `read` allows, a line or [`DIFF_CHUNK`] bytes
    /// of one at a time.
    fn read(&mut self, mut output: impl io::BufRead) -> io::Result<()> {
        let mut piece = Vec::new();
        // Whether the piece starts a line: not when it is the rest of a long one.
        let mut starts_line = true;
        loop {
            piece.clear();
            let mut limited = (&mut output).take(DIFF_CHUNK as u64);
            if io::BufRead::read_until(&mut limited, b'\n', &mut piece)? == 0 {
                return Ok(());
            }
            self.take(&piece, starts_line);
            starts_line = piece.ends_with(b"\n");
            self.seen += piece.len() as u64;
            if self.seen > self.limits.read {
                self.stop();
                return Ok(());
            }
        }
    }

    /// Stops the reading before the output ended: the file being read was not read whole, so
    /// its hunks go, and it is listed with the lines counted so far.
    fn stop(&mut self) {
        self.cut_short = true;
        if let Some(file) = &mut self.current
            && let Some(hunks) = file.hunks
            && !file.cut
        {
            self.patch.truncate(hunks);
            file.cut = true;
        }
    }

    /// Takes the next piece of the diff: a line, or part of one longer than [`DIFF_CHUNK`].
    fn take(&mut self, piece: &[u8], starts_line: bool) {
        // No line of a hunk starts so: each starts with a space, `+`, `-` or `\`.
        if starts_line && piece.starts_with(b"diff --git ") {
            self.end_file();
            self.current = Some(DiffFile {
                index: self.files,
                start: self.patch.len(),
                hunks: None,
                end: 0,
                cut: false,
                added: 0,
                removed: 0,
            });
            self.files += 1;
        }
        let Some(mut file) = self.current else {
            self.patch.extend_from_slice(piece);
            return;
        };
        if starts_line {
            match (file.hunks, piece.first()) {
                (None, _) if piece.starts_with(b"@@") => file.hunks = Some(self.patch.len()),
                // Past the first hunk header only: `--- a/x` and `+++ b/x` come before it.
                (Some(_), Some(b'+')) => file.added += 1,
                (Some(_), Some(b'-')) => file.removed += 1,
                _ => {}
            }
        }
        if !file.cut {
            self.patch.extend_from_slice(piece);
            self.bound(&mut file);
        }
        self.current = Some(file);
    }

    /// Holds the patch to the limits after a piece of `file`, the one being read, was added:
    /// drops its hunks when the diff is over `total` and the file is what does not fit.
    fn bound(&mut self, file: &mut DiffFile) {
        // The header lines are kept whatever the size.
        let Some(mut hunks) = file.hunks else { return };
        if !self.over && self.patch.len() as u64 > self.limits.total {
            self.over = true;
            let dropped = self.drop_large();
            file.start -= dropped;
            hunks -= dropped;
            file.hunks = Some(hunks);
        }
        if self.over
            && (self.patch.len() as u64 > self.limits.total
                || (self.patch.len() - file.start) as u64 > self.limits.file)
        {
            self.patch.truncate(hunks);
            file.cut = true;
        }
    }

    /// The file being read ended: it is too large when its hunks were dropped, and else
    /// remembered while the whole diff may still fit.
    fn end_file(&mut self) {
        let Some(mut file) = self.current.take() else {
            return;
        };
        if file.cut {
            self.too_large.push(file.too_large());
        } else if !self.over {
            file.end = self.patch.len();
            self.whole.push(file);
        }
    }

    /// Drops the hunks of the files read whole whose diff is over the bound of one file,
    /// closing the patch up over them, and returns the bytes dropped. Called once, when the
    /// diff first goes over `total`: until then no file was held to that bound.
    fn drop_large(&mut self) -> usize {
        // Up to `read` the patch was looked at, and what is kept of it is before `write`.
        let (mut read, mut write) = (0, 0);
        for file in std::mem::take(&mut self.whole) {
            let large = (file.end - file.start) as u64 > self.limits.file;
            let keep = match file.hunks {
                Some(hunks) if large => {
                    self.too_large.push(file.too_large());
                    hunks
                }
                _ => file.end,
            };
            self.patch.copy_within(read..keep, write);
            write += keep - read;
            read = file.end;
        }
        let len = self.patch.len();
        self.patch.copy_within(read..len, write);
        self.patch.truncate(write + len - read);
        read - write
    }

    /// The diff read, once the output ended.
    fn finish(mut self) -> PageDiff {
        self.end_file();
        PageDiff {
            patch: match String::from_utf8(self.patch) {
                Ok(patch) => patch,
                Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
            },
            too_large: self.too_large,
            cut_short: self.cut_short,
        }
    }
}

/// Runs `git` in `dir` and returns what it printed.
fn git(dir: &Path, args: &[&str]) -> Result<String> {
    run_git(dir, None, args)
}

/// Runs a single `git rev-parse --show-toplevel --absolute-git-dir` in `dir`, falling back to
/// two separate calls only when either path holds an embedded newline.
fn rev_parse_root_and_git_dir(dir: &Path) -> Result<(PathBuf, PathBuf)> {
    let args = ["rev-parse", "--show-toplevel", "--absolute-git-dir"].map(OsStr::new);
    let out = run_git_with(dir, Search::Up, None, &args, None)?;
    if let Some(body) = out.strip_suffix(b"\n")
        && let Some(split) = body.iter().position(|&b| b == b'\n')
    {
        let root = &body[..split];
        let git_dir = &body[split + 1..];
        if !root.is_empty() && !git_dir.is_empty() && !git_dir.contains(&b'\n') {
            return Ok((
                PathBuf::from(OsString::from_vec(root.to_vec())),
                PathBuf::from(OsString::from_vec(git_dir.to_vec())),
            ));
        }
    }
    let root = rev_parse_path(dir, Search::Up, "--show-toplevel")?;
    let git_dir = rev_parse_path(dir, Search::Up, "--absolute-git-dir")?;
    Ok((root, git_dir))
}

/// Runs `git rev-parse <option>` in `dir` and returns the one path it prints, byte for byte:
/// a path may hold a newline, or bytes that are not UTF-8.
fn rev_parse_path(dir: &Path, search: Search, option: &str) -> Result<PathBuf> {
    let args = ["rev-parse", option].map(OsStr::new);
    let mut path = run_git_with(dir, search, None, &args, None)?;
    // git ends the path with one newline; any other newline is part of the path.
    if path.pop() != Some(b'\n') || path.is_empty() {
        return Err(Error::Git {
            command: format!("rev-parse {option}"),
            // git exited successfully and wrote nothing to stderr; this field then says what
            // was wrong with its output instead.
            stderr: "(no error output, and stdout is not one path ending in a newline)".to_owned(),
        });
    }
    Ok(PathBuf::from(OsString::from_vec(path)))
}

/// Runs `git` in `dir`, with `index` as its index file when given, and returns what it
/// printed.
fn run_git(dir: &Path, index: Option<&Path>, args: &[&str]) -> Result<String> {
    // A file name that is not UTF-8 is shown with replacement characters and then fails to
    // open. Accepted: the page and its JSON are UTF-8, so such a name cannot round-trip.
    run_git_bytes(dir, index, args).map(|out| {
        String::from_utf8(out)
            .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
    })
}

/// [`run_git`], returning the bytes git printed.
fn run_git_bytes(dir: &Path, index: Option<&Path>, args: &[&str]) -> Result<Vec<u8>> {
    let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    run_git_with(dir, Search::Here, index, &args, None)
}

/// Reads up to `MAX_GREP_LINE_BYTES` into `line` up to `\n`, discarding any remaining bytes on
/// an oversized line without extra heap allocations.
fn read_bounded_line(
    reader: &mut impl io::BufRead,
    line: &mut Vec<u8>,
) -> io::Result<(usize, bool)> {
    use std::io::Read as _;
    const MAX_GREP_LINE_BYTES: u64 = 16 * 1024;
    let n = {
        let mut limited = reader.by_ref().take(MAX_GREP_LINE_BYTES);
        io::BufRead::read_until(&mut limited, b'\n', line)?
    };
    if n == 0 || line.ends_with(b"\n") {
        return Ok((n, false));
    }
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            reader.consume(pos + 1);
            break;
        }
        let len = buf.len();
        reader.consume(len);
    }
    Ok((n, true))
}

/// One line of `git grep -z -n --column` output, `path\0line\0column\0text\n`, as a
/// [`SearchMatch`] with its text cut to 300 characters. The path is git's verbatim (`-z`), so
/// a name with a colon or a character git would otherwise quote comes through whole.
fn parse_grep_line(raw: &[u8]) -> Option<SearchMatch> {
    let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
    let mut fields = raw.splitn(4, |&byte| byte == 0);
    let path = fields.next().filter(|path| !path.is_empty())?;
    let number = |field: Option<&[u8]>| std::str::from_utf8(field?).ok()?.parse::<u64>().ok();
    let line = number(fields.next())?;
    let column = number(fields.next())?;
    let text = String::from_utf8_lossy(fields.next()?);
    Some(SearchMatch {
        path: String::from_utf8_lossy(path).into_owned(),
        line,
        column,
        text: text.chars().take(300).collect(),
    })
}

/// Where git looks for the repository of the folder it runs in.
#[derive(Debug)]
enum Search {
    /// In the folder and every folder above it, as git does by default: only in
    /// [`Repo::open`], whose callers check the root they get where it matters
    /// ([`crate::thread::open`]).
    Up,
    /// In the folder alone. Every other call runs in a working tree's top folder, and when
    /// its `.git` is gone (an agent in a thread's worktree may delete it), searching up
    /// would act on whatever repository holds the folder, a dotfiles repository in the
    /// home folder, say. git then fails instead, except under a folder whose path holds a
    /// colon (see [`run_git_with`]), which a thread's worktree is never put in
    /// ([`crate::thread::plan`]).
    Here,
}

/// A file deleted when this is dropped, whatever happened meanwhile; one already gone is fine.
struct RemovedOnDrop(PathBuf);

impl Drop for RemovedOnDrop {
    fn drop(&mut self) {
        drop(fs::remove_file(&self.0));
    }
}

/// Runs `git` in `dir` with arguments that may be paths, writes `input` to its standard input
/// when given, and returns what it printed. Without `input` its standard input is empty, so
/// a command that reads a credential from it fails instead of waiting; with
/// `GIT_TERMINAL_PROMPT=0` neither does git ask on the terminal. ssh can still read a key's
/// passphrase from the terminal Postil was started from, which the app from the Dock lacks.
fn run_git_with(
    dir: &Path,
    search: Search,
    index: Option<&Path>,
    args: &[&OsStr],
    input: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let mut command = git_command(dir, search);
    command.args(args);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    output_of(command, args, input)
}

/// The entries of `git status --porcelain -z` output: each one's two status columns, its path
/// and, for a rename or a copy, its source, which follows it as a field of its own. `XY path`:
/// a rename shows in either column, `R ` once staged and ` R` when only the working tree has
/// it (the moved file added with `git add -N`).
fn status_entries(status: &str) -> Vec<(&str, &str, Option<&str>)> {
    let mut entries = Vec::new();
    let mut fields = status.split_terminator('\0');
    while let Some(field) = fields.next() {
        // The columns are ASCII; a field too short for them has no path.
        let (code, path) = field.split_at(field.len().min(3));
        let columns = code.get(..2).unwrap_or(code);
        let renamed = columns.bytes().any(|column| matches!(column, b'R' | b'C'));
        let source = if renamed { fields.next() } else { None };
        entries.push((columns, path, source));
    }
    entries
}

/// The page's code for the two status columns `xy` of a `git status --porcelain` entry: `?`
/// untracked, else `D`, `A` or `R` when either column says deleted, added or renamed, in that
/// order, else `M`.
fn status_code(xy: &str) -> &'static str {
    if xy == "??" {
        "?"
    } else if xy.contains('D') {
        "D"
    } else if xy.contains('A') {
        "A"
    } else if xy.contains('R') {
        "R"
    } else {
        "M"
    }
}

/// `git -C <dir>`, set to find the repository at `dir` as `search` says and never to prompt
/// ([`run_git_with`]), with no arguments yet.
fn git_command(dir: &Path, search: Search) -> Command {
    let mut command = Command::new("git");
    match (search, dir.parent()) {
        // git looks in `dir`, then stops before the ceiling, its parent. It resolves links
        // in both before comparing them. The variable is a colon-separated list with no
        // escape, so a parent whose path holds a colon is read as two paths, neither of them
        // the parent, and git searches up as with `Search::Up`. Refusing instead would stop
        // Postil in every repository under such a folder; `thread::plan` keeps colons out of
        // the paths of threads' worktrees, where agents work.
        (Search::Here, Some(parent)) => drop(command.env("GIT_CEILING_DIRECTORIES", parent)),
        (Search::Here, None) | (Search::Up, _) => {}
    }
    command
        .arg("-C")
        .arg(dir)
        // Never wait on a terminal prompt: there is none, and a send would hang.
        .env("GIT_TERMINAL_PROMPT", "0")
        // Messages in English whatever the user's locale: `Repo::open` matches one of them.
        .env("LC_ALL", "C")
        // The repository is the one `-C` names. These variables, inherited from a terminal
        // that a script or a hook left them set in, would point git somewhere else, `git init`
        // included.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_NAMESPACE");
    command
}

/// Runs `command`, a [`git_command`] given its `args`, writing `input` to its standard input
/// when given (empty otherwise), and returns what it printed.
fn output_of(mut command: Command, args: &[&OsStr], input: Option<&[u8]>) -> Result<Vec<u8>> {
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().map_err(Error::SpawnGit)?;
    let output = std::thread::scope(|scope| {
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            // On a thread of its own: git may fill its output pipe before it reads all of the
            // input, and this thread reads that output. A git that exits early closes the
            // pipe, and the write fails; its exit status and message then say why.
            scope.spawn(move || drop(stdin.write_all(input)));
        }
        child.wait_with_output()
    })
    .map_err(Error::SpawnGit)?;

    if !output.status.success() {
        let command: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
        return Err(Error::Git {
            command: command.join(" "),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }

    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    /// Runs `list` as a [`Shared`] listing's run on a thread of its own, held until a second
    /// caller waits for it, and returns what the two callers got, the one that ran it first.
    fn shared_by_two(
        shared: &Shared<Vec<String>>,
        list: impl FnOnce() -> Result<Vec<String>> + Send,
    ) -> (Option<Result<Vec<String>>>, Result<Vec<String>>) {
        let (started, is_started) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|scope| {
            let leader = scope.spawn(move || {
                shared.get(|| {
                    started.send(()).unwrap();
                    released.recv().unwrap();
                    list()
                })
            });
            is_started.recv().unwrap();
            let waiter = scope.spawn(|| shared.get(|| Ok(vec!["a run of its own".to_owned()])));
            // The slot, the leader and the waiter each hold the run.
            while shared
                .0
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|flight| Arc::strong_count(flight) < 3)
            {
                std::thread::yield_now();
            }
            release.send(()).unwrap();
            (leader.join().ok(), waiter.join().unwrap())
        })
    }

    #[test]
    fn callers_at_once_share_one_run_of_a_listing_and_the_next_caller_starts_another() {
        let shared = Shared::new();
        let listed = || Ok(vec!["a.rs".to_owned()]);
        let (led, waited) = shared_by_two(&shared, listed);
        assert_eq!(led.unwrap().unwrap(), ["a.rs"]);
        assert_eq!(waited.unwrap(), ["a.rs"]);
        // The run ended: nothing of it is kept for the next caller.
        assert!(shared.0.lock().unwrap().is_none());
        assert_eq!(
            shared.get(|| Ok(vec!["b.rs".to_owned()])).unwrap(),
            ["b.rs"]
        );

        // A failed run fails its waiter with the same words.
        let failed = || Err(Error::BadRequest("no listing".to_owned()));
        let (led, waited) = shared_by_two(&shared, failed);
        assert!(matches!(led, Some(Err(Error::BadRequest(_)))));
        assert!(matches!(waited, Err(Error::Git { stderr, .. }) if stderr.contains("no listing")));
    }

    #[test]
    fn a_listing_whose_run_panics_fails_its_waiter_and_frees_the_next_caller() {
        let shared = Shared::new();
        let (led, waited) = shared_by_two(&shared, || panic!("the listing panics"));
        assert!(led.is_none());
        assert!(matches!(waited, Err(Error::Git { stderr, .. }) if stderr.contains("cut short")));
        assert_eq!(
            shared.get(|| Ok(vec!["b.rs".to_owned()])).unwrap(),
            ["b.rs"]
        );
    }

    #[test]
    fn a_folder_named_like_an_option_is_still_asked_about_as_a_path() {
        let dir = TempDir::new("repo-ignored-dash");
        let repo = Repo::init(dir.path()).unwrap();
        fs::write(dir.path().join(".gitignore"), "-build/\ntarget/\n").unwrap();
        let asked = ["-build/", "target/", "src/"].map(str::to_owned);
        let ignored = repo.ignored_among(&asked);
        assert!(ignored.contains("-build/"), "not read as an option");
        assert!(ignored.contains("target/"));
        assert!(!ignored.contains("src/"));
        assert!(repo.ignored_among(&asked[2..]).is_empty(), "none ignored");
    }

    /// git lists `logs/` and `web/` too, as folders with nothing but ignored files in them;
    /// no rule ignores either, and a thread's cleanup moves every folder listed to the trash.
    #[test]
    fn a_folder_that_only_holds_ignored_files_is_not_an_ignored_folder() {
        let dir = TempDir::new("repo-ignored-folders");
        let repo = Repo::init(dir.path()).unwrap();
        let rules = "*.log\ntarget/\nnode_modules/\n";
        fs::write(dir.path().join(".gitignore"), rules).unwrap();
        for (folder, file) in [
            ("logs", "a.log"),
            ("target", "built"),
            ("web/node_modules", "module"),
            ("src", "b.log"),
        ] {
            fs::create_dir_all(dir.path().join(folder)).unwrap();
            fs::write(dir.path().join(folder).join(file), "x").unwrap();
        }
        fs::write(dir.path().join("src/a.rs"), "x").unwrap();
        assert_eq!(
            repo.ignored_folders().unwrap(),
            ["target", "web/node_modules"]
        );
    }

    #[test]
    fn a_path_git_cannot_judge_loses_only_itself_not_the_folders_after_it() {
        let dir = TempDir::new("repo-ignored-beyond-link");
        let repo = Repo::init(dir.path()).unwrap();
        fs::write(dir.path().join(".gitignore"), "target/\nnode_modules/\n").unwrap();
        fs::create_dir(dir.path().join("real")).unwrap();
        std::os::unix::fs::symlink("real", dir.path().join("link")).unwrap();
        // git stops the whole batch at a path beyond a symbolic link (exit 128).
        let asked = ["target/", "link/x/", "node_modules/"].map(str::to_owned);
        let ignored = repo.ignored_among(&asked);
        assert!(ignored.contains("target/"), "{ignored:?}");
        assert!(
            ignored.contains("node_modules/"),
            "asked after the failure: {ignored:?}"
        );
        assert!(!ignored.contains("link/x/"));
    }

    #[test]
    fn the_memory_name_is_the_remote_s_last_segment_as_hippius_mem_reads_it() {
        for (url, name) in [
            (
                "https://github.com/GeorgiosDelkos/postil.git",
                Some("postil"),
            ),
            ("https://github.com/GeorgiosDelkos/postil", Some("postil")),
            ("git@github.com:GeorgiosDelkos/postil.git\n", Some("postil")),
            ("ssh://git@host.example:22/team/postil", Some("postil")),
            ("https://github.com/team/postil.git/", Some("postil")),
            // A nested group: the last segment, and one `.git` only.
            (
                "https://gitlab.com/group/sub/tool.git.git",
                Some("tool.git"),
            ),
            // An org alone, a local path and a drive letter name no repository.
            ("https://github.com/team", None),
            ("/srv/git/postil.git", None),
            ("C:/work/postil", None),
            // A two-character host is a host.
            ("git@gh:team/postil", Some("postil")),
            ("", None),
        ] {
            assert_eq!(memory_repo_name(url), name, "{url:?}");
        }
    }

    #[test]
    fn the_memory_name_comes_from_origin_and_not_from_the_folder() {
        let dir = TempDir::new("repo-memory-name");
        let root = dir.path().join("agent-worktree");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "--quiet"]).unwrap();
        let repo = Repo::open(&root).unwrap();
        assert_eq!(repo.memory_name(), None, "no origin: no name");

        git(
            &root,
            &["remote", "add", "origin", "git@github.com:Owner/postil.git"],
        )
        .unwrap();
        assert_eq!(repo.memory_name().as_deref(), Some("postil"));
    }

    #[test]
    fn a_working_tree_whose_git_folder_is_gone_fails_instead_of_reaching_the_one_above() {
        let dir = TempDir::new("repo-no-search-up");
        git(dir.path(), &["init", "--quiet"]).unwrap();
        let inner = dir.path().join("inner");
        fs::create_dir(&inner).unwrap();
        git(&inner, &["init", "--quiet"]).unwrap();
        fs::write(inner.join("a.txt"), "a\n").unwrap();
        let repo = Repo::open(&inner).unwrap();
        assert_eq!(repo.changed().unwrap(), ["a.txt"]);

        fs::remove_dir_all(inner.join(".git")).unwrap();

        // The outer repository would list `inner/a.txt` as untracked.
        let error = repo.changed().unwrap_err();
        assert!(
            matches!(&error, Error::Git { stderr, .. } if stderr.contains("not a git repository")),
            "{error:?}"
        );
    }

    /// Each `git worktree add` reads every other worktree's record, which one being added
    /// beside it holds half written for a moment: started together, every add still succeeds.
    #[test]
    fn worktrees_added_at_once_are_all_made() {
        let dir = TempDir::new("repo-worktrees-at-once");
        let root = dir.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "--quiet"]).unwrap();
        fs::write(root.join("a.txt"), "one\n").unwrap();
        let repo = Repo::open(&root).unwrap();
        let fork = repo.commit_all("first").unwrap();
        let fork = fork.as_str();
        for round in 0..8 {
            std::thread::scope(|scope| {
                let adds: Vec<_> = (0..16)
                    .map(|n| {
                        let (repo, dir) = (&repo, &dir);
                        scope.spawn(move || {
                            let branch = format!("w{round}-{n}");
                            let path = dir.path().join(&branch);
                            repo.add_worktree(
                                &path,
                                Checkout::New {
                                    branch: &branch,
                                    fork,
                                },
                            )
                        })
                    })
                    .collect();
                for add in adds {
                    add.join().unwrap().unwrap();
                }
            });
        }
    }

    /// A linked worktree's branch is in the common git dir: its `HEAD` is read from there,
    /// without asking git, and follows a commit made in the worktree.
    #[test]
    fn a_linked_worktree_s_head_is_read_from_the_common_git_dir() {
        let dir = TempDir::new("repo-worktree-head");
        let root = dir.path().join("repo");
        fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "--quiet"]).unwrap();
        fs::write(root.join("a.txt"), "one\n").unwrap();
        let repo = Repo::open(&root).unwrap();
        let fork = repo.commit_all("first").unwrap();
        let path = dir.path().join("linked");
        let checkout = Checkout::New {
            branch: "postil/r1",
            fork: &fork,
        };
        repo.add_worktree(&path, checkout).unwrap();
        let tree = Repo::open(&path).unwrap();
        assert_eq!(tree.head_from_files().as_deref(), Some(fork.as_str()));

        fs::write(path.join("a.txt"), "two\n").unwrap();
        let tip = tree.commit_all("second").unwrap();
        assert_ne!(tip, fork);
        assert_eq!(tree.head_from_files().as_deref(), Some(tip.as_str()));
        assert_eq!(repo.branch_commit("postil/r1").unwrap(), Some(tip));
    }

    #[test]
    fn working_diff_is_against_head_or_the_index() {
        let dir = TempDir::new("repo-working-diff");
        git(dir.path(), &["init", "--quiet"]).unwrap();
        let repo = Repo::open(dir.path()).unwrap();
        let working_diff = || {
            let diff = repo.working_diff().unwrap();
            assert_eq!(diff.too_large, []);
            diff.patch
        };
        fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git(dir.path(), &["add", "a.txt"]).unwrap();
        // No commit yet: against the index, which already has a.txt.
        assert_eq!(working_diff(), "");
        fs::write(dir.path().join("a.txt"), "two\n").unwrap();
        let unborn = working_diff();
        assert!(unborn.contains("-one\n+two\n"), "{unborn}");

        repo.commit_all("first").unwrap();
        assert_eq!(working_diff(), "");
        // Staged and unstaged changes alike are against HEAD.
        fs::write(dir.path().join("a.txt"), "three\n").unwrap();
        git(dir.path(), &["add", "a.txt"]).unwrap();
        let staged = working_diff();
        assert!(staged.contains("-two\n+three\n"), "{staged}");
        // The format is the page's whatever the config: a rename is a removal and an addition,
        // under `a/` and `b/`.
        repo.commit_all("second").unwrap();
        git(dir.path(), &["config", "diff.mnemonicPrefix", "true"]).unwrap();
        git(dir.path(), &["config", "diff.renames", "true"]).unwrap();
        git(dir.path(), &["mv", "a.txt", "b.txt"]).unwrap();
        let moved = working_diff();
        assert!(!moved.contains("rename from"), "{moved}");
        // A file named like the revision is no revision.
        fs::write(dir.path().join("head"), "a file\n").unwrap();
        assert_eq!(working_diff(), moved);
        fs::remove_file(dir.path().join("head")).unwrap();
        assert!(moved.contains("--- a/a.txt\n+++ /dev/null\n"), "{moved}");
        assert!(moved.contains("--- /dev/null\n+++ b/b.txt\n"), "{moved}");
    }

    /// A tracked file saved again with the same text has new stat data and no change. `git
    /// diff` would by default write the stat data to the index, under the index's lock, which
    /// the engineer's or an agent's own `git add` at that moment then fails on.
    #[test]
    fn working_diff_leaves_the_index_alone_when_only_a_file_s_time_changed() {
        let dir = TempDir::new("repo-working-diff-index");
        git(dir.path(), &["init", "--quiet"]).unwrap();
        let repo = Repo::open(dir.path()).unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "one\n").unwrap();
        repo.commit_all("first").unwrap();
        let index = dir.path().join(".git/index");
        for against_head in [true, false] {
            if !against_head {
                // No commit: the diff is of the index and the working tree.
                fs::remove_dir_all(dir.path().join(".git/refs/heads")).unwrap();
                assert_eq!(repo.head().unwrap(), None);
            }
            let touched = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
            let opened = File::options().write(true).open(&file).unwrap();
            opened.set_modified(touched).unwrap();
            drop(opened);
            let before = fs::read(&index).unwrap();
            assert_eq!(repo.working_diff().unwrap(), PageDiff::default());
            assert!(fs::read(&index).unwrap() == before, "the index was written");
        }
    }

    /// A repository whose working tree changes `small.txt` (one line), `large.txt` (400
    /// lines of 100 bytes added, 2 removed), `tiny.txt` (one line), a binary file, and renames
    /// `old.txt` to `new.txt`: the diffs the bounded reader's tests read.
    fn repo_with_a_large_change(name: &str) -> (TempDir, Repo) {
        let dir = TempDir::new(name);
        git(dir.path(), &["init", "--quiet"]).unwrap();
        let repo = Repo::open(dir.path()).unwrap();
        let write = |file: &str, text: &[u8]| fs::write(dir.path().join(file), text).unwrap();
        write("large.txt", b"first\nsecond\n");
        write("small.txt", b"one\n");
        write("tiny.txt", b"one\n");
        write("old.txt", b"moved\n");
        write("image.bin", b"\0\x01\x02");
        repo.commit_all("first").unwrap();
        write(
            "large.txt",
            format!("{}\n", "x".repeat(99)).repeat(400).as_bytes(),
        );
        write("small.txt", b"two\n");
        write("tiny.txt", b"two\n");
        write("image.bin", b"\0\x03\x04");
        git(dir.path(), &["mv", "old.txt", "new.txt"]).unwrap();
        (dir, repo)
    }

    /// The paths of `patch`'s `diff --git` headers that have at least one hunk after them.
    fn files_with_hunks(patch: &str) -> Vec<&str> {
        patch
            .split("diff --git a/")
            .skip(1)
            .filter(|file| file.contains("\n@@ "))
            .filter_map(|file| file.split(' ').next())
            .collect()
    }

    #[test]
    fn a_diff_within_the_total_is_whole_whatever_one_file_takes() {
        let (_dir, repo) = repo_with_a_large_change("repo-diff-fits");
        // The large file's diff is some 40 kB: over the bound of one file, within the total.
        let limits = DiffLimits {
            total: 1_000_000,
            file: 1_000,
            read: u64::MAX,
        };
        let diff = repo.working_diff_within(limits).unwrap();
        assert_eq!(diff.too_large, []);
        assert_eq!(diff.patch.matches("\n+xxx").count(), 400);
        assert_eq!(
            files_with_hunks(&diff.patch),
            ["large.txt", "new.txt", "old.txt", "small.txt", "tiny.txt"]
        );
        // A binary file has its header and no hunk, and a rename is a removal and an addition.
        assert!(
            diff.patch
                .contains("Binary files a/image.bin and b/image.bin differ\n"),
            "{}",
            diff.patch
        );
        assert!(diff.patch.contains("--- a/old.txt\n+++ /dev/null\n"));
        assert!(diff.patch.contains("--- /dev/null\n+++ b/new.txt\n"));
        // The run's diff is read the same way.
        let before = repo.head().unwrap().unwrap();
        let after = repo.snapshot().unwrap();
        assert_eq!(repo.diff(&before, &after).unwrap(), diff);
    }

    #[test]
    fn a_diff_over_the_total_drops_the_hunks_of_the_file_over_its_bound() {
        let (_dir, repo) = repo_with_a_large_change("repo-diff-one-large");
        // The total is passed in the large file, the second of the six; the others fit.
        let limits = DiffLimits {
            total: 20_000,
            file: 5_000,
            read: u64::MAX,
        };
        let diff = repo.working_diff_within(limits).unwrap();
        assert_eq!(
            diff.too_large,
            [TooLarge {
                file: 1,
                added: 400,
                removed: 2
            }]
        );
        assert!(diff.patch.len() < 5_000, "{}", diff.patch.len());
        // Every file is still listed, the large one with its header lines alone.
        assert_eq!(diff.patch.matches("diff --git ").count(), 6);
        assert!(
            diff.patch
                .contains("--- a/large.txt\n+++ b/large.txt\ndiff --git a/new.txt b/new.txt\n"),
            "{}",
            diff.patch
        );
        assert_eq!(
            files_with_hunks(&diff.patch),
            ["new.txt", "old.txt", "small.txt", "tiny.txt"]
        );
        assert!(
            diff.patch
                .contains("Binary files a/image.bin and b/image.bin differ\n")
        );
        assert!(diff.patch.contains("-one\n+two\n"), "{}", diff.patch);
        // As the page reads it (`ui/patch.js`, `parsePatch`).
        assert_eq!(
            serde_json::to_value(&diff).unwrap()["tooLarge"],
            serde_json::json!([{ "file": 1, "added": 400, "removed": 2 }])
        );
    }

    /// The total is passed after the large file was read whole: its hunks are dropped then,
    /// and the files after it are placed right in the patch closed up over them.
    #[test]
    fn a_file_read_before_the_total_was_passed_is_held_to_its_bound_too() {
        let (dir, repo) = repo_with_a_large_change("repo-diff-large-first");
        let line = format!("{}\n", "y".repeat(99));
        fs::write(dir.path().join("small.txt"), line.repeat(30)).unwrap();
        fs::write(dir.path().join("tiny.txt"), line.repeat(30)).unwrap();
        // The large file (some 40 kB) fits the total alone, not with the two after it
        // (some 3 kB each), which fit once it is dropped.
        let limits = DiffLimits {
            total: 43_000,
            file: 5_000,
            read: u64::MAX,
        };
        let diff = repo.working_diff_within(limits).unwrap();
        assert_eq!(
            diff.too_large,
            [TooLarge {
                file: 1,
                added: 400,
                removed: 2
            }]
        );
        assert_eq!(
            files_with_hunks(&diff.patch),
            ["new.txt", "old.txt", "small.txt", "tiny.txt"]
        );
        assert_eq!(diff.patch.matches("\n+yyy").count(), 60);
        assert!(!diff.patch.contains("xxx"), "{}", diff.patch);
    }

    #[test]
    fn a_diff_over_the_total_in_small_files_keeps_those_that_fit_and_lists_the_rest() {
        let (dir, repo) = repo_with_a_large_change("repo-diff-total");
        fs::write(dir.path().join("large.txt"), "third\n").unwrap();
        // No file is over its bound, and the total is passed at the end of `old.txt`: the
        // files before it keep their hunks, and it and those after it their counts alone.
        let whole = repo.working_diff().unwrap().patch;
        let limits = DiffLimits {
            total: whole.find("diff --git a/small.txt").unwrap() as u64 - 1,
            file: 5_000,
            read: u64::MAX,
        };
        let diff = repo.working_diff_within(limits).unwrap();
        assert_eq!(files_with_hunks(&diff.patch), ["large.txt", "new.txt"]);
        let counts = |file, added, removed| TooLarge {
            file,
            added,
            removed,
        };
        assert_eq!(
            diff.too_large,
            [counts(3, 0, 1), counts(4, 1, 1), counts(5, 1, 1)]
        );
        assert_eq!(diff.patch.matches("diff --git ").count(), 6);
        assert!(diff.patch.contains("deleted file mode"), "{}", diff.patch);
    }

    /// A line longer than the reader's piece passes in pieces: its start alone is looked at,
    /// so text that reads like a header inside it is no header, and it counts once.
    #[test]
    fn a_line_longer_than_a_piece_is_one_line() {
        let long = format!("{}diff --git a/x b/x\n", "z".repeat(DIFF_CHUNK - "+".len()));
        let output = format!(
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+{long}"
        );
        let read = |limits| {
            let mut filter = DiffFilter::new(limits);
            filter.read(output.as_bytes()).unwrap();
            filter.finish()
        };
        let whole = read(DiffLimits::PAGE);
        assert_eq!(whole.patch, output);
        assert_eq!(whole.too_large, []);
        let cut = read(DiffLimits {
            total: 100,
            file: 100,
            read: u64::MAX,
        });
        assert_eq!(
            cut.patch,
            "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n"
        );
        assert_eq!(
            cut.too_large,
            [TooLarge {
                file: 0,
                added: 1,
                removed: 1
            }]
        );
    }

    /// Past the most that is read of a diff, git is stopped and the reply says it was cut
    /// short: the files read whole are in it, the one being read is listed without its
    /// hunks, and the rest are not there. That is no error, though git ended at a closed pipe.
    #[test]
    fn a_diff_past_what_is_read_is_cut_short_and_says_so() {
        let dir = TempDir::new("repo-working-diff-cut-short");
        git(dir.path(), &["init", "--quiet"]).unwrap();
        let repo = Repo::open(dir.path()).unwrap();
        // Three files that each grow by 2 MiB, more than a pipe holds, so git is still
        // writing when the reading stops in the second.
        let names = ["a.txt", "b.txt", "c.txt"];
        for name in names {
            fs::write(dir.path().join(name), "one\n").unwrap();
        }
        repo.commit_all("first").unwrap();
        let text = "a line of the file\n".repeat(2 * 1024 * 1024 / 19);
        for name in names {
            fs::write(dir.path().join(name), &text).unwrap();
        }
        let limits = DiffLimits {
            total: u64::MAX,
            file: u64::MAX,
            read: 3 * 1024 * 1024,
        };
        let diff = repo.working_diff_within(limits).unwrap();
        assert!(diff.cut_short);
        assert!(diff.patch.contains("+++ b/a.txt\n@@"), "a.txt is whole");
        assert!(
            diff.patch.ends_with("+++ b/b.txt\n"),
            "b.txt lost its hunks"
        );
        assert!(!diff.patch.contains("c.txt"), "c.txt was not reached");
        assert_eq!(diff.too_large.len(), 1);
        assert_eq!(diff.too_large[0].file, 1);

        let whole = repo.working_diff_within(DiffLimits::PAGE).unwrap();
        assert!(!whole.cut_short);
        assert!(whole.patch.contains("c.txt"));
    }

    /// A diff with a change to a file not in UTF-8 is shown, with a replacement character;
    /// and git's warnings, one a file, are read beside the diff, so a flood of them (more than
    /// a pipe holds) does not leave git and Postil each waiting on the other.
    #[test]
    fn working_diff_shows_a_latin_1_change_and_outlasts_a_warning_for_every_file() {
        let dir = TempDir::new("repo-working-diff-stderr");
        git(dir.path(), &["init", "--quiet"]).unwrap();
        let repo = Repo::open(dir.path()).unwrap();
        fs::write(dir.path().join("latin.txt"), b"caf\xe9\n").unwrap();
        let files = 1500;
        for file in 0..files {
            fs::write(dir.path().join(format!("f{file}.txt")), "one\n").unwrap();
        }
        repo.commit_all("first").unwrap();
        fs::write(dir.path().join("latin.txt"), b"th\xe9\n").unwrap();
        let diff = repo.working_diff().unwrap().patch;
        assert!(diff.contains("+th\u{fffd}\n"), "{diff}");

        // Each changed file has git warn that its line endings will change.
        git(dir.path(), &["config", "core.autocrlf", "true"]).unwrap();
        for file in 0..files {
            fs::write(dir.path().join(format!("f{file}.txt")), "two\n").unwrap();
        }
        let (done, finished) = std::sync::mpsc::channel();
        let root = dir.path().to_owned();
        std::thread::spawn(move || {
            let repo = Repo::open(&root).unwrap();
            drop(
                done.send(
                    repo.working_diff()
                        .map(|diff| diff.patch.matches("+two").count()),
                ),
            );
        });
        let counted = finished
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the diff ended");
        assert_eq!(counted.unwrap(), files);
    }

    /// A file written outside a sparse checkout's patterns is in the snapshot, which git's
    /// `add --all` refuses without `--sparse`.
    #[test]
    fn a_snapshot_in_a_sparse_checkout_holds_a_file_outside_its_patterns() {
        let dir = TempDir::new("repo-snapshot-sparse");
        let root = dir.path();
        git(root, &["init", "--quiet"]).unwrap();
        git(root, &["config", "user.name", "Postil Test"]).unwrap();
        git(root, &["config", "user.email", "test@example.invalid"]).unwrap();
        fs::create_dir_all(root.join("a")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        fs::write(root.join("a/x"), "x\n").unwrap();
        fs::write(root.join("b/y"), "y\n").unwrap();
        git(root, &["add", "--all"]).unwrap();
        git(root, &["commit", "--quiet", "-m", "first"]).unwrap();
        git(root, &["sparse-checkout", "set", "a"]).unwrap();
        let repo = Repo::open(root).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        fs::write(root.join("b/z"), "z\n").unwrap();
        let tree = repo.snapshot().unwrap();
        let listed = git(root, &["ls-tree", "-r", "--name-only", &tree]).unwrap();
        assert!(listed.lines().any(|path| path == "b/z"), "{listed}");
    }

    /// A submodule moved by a commit is in the commit's patch as git apply reads it, whatever
    /// the engineer's `diff.submodule`.
    #[test]
    fn a_patch_holds_a_submodule_s_move_whatever_the_config() {
        let dir = TempDir::new("repo-patch-submodule");
        let root = dir.path();
        git(root, &["init", "--quiet"]).unwrap();
        git(root, &["config", "user.name", "Postil Test"]).unwrap();
        git(root, &["config", "user.email", "test@example.invalid"]).unwrap();
        fs::write(root.join("a.txt"), "a\n").unwrap();
        git(root, &["add", "--all"]).unwrap();
        git(root, &["commit", "--quiet", "-m", "first"]).unwrap();
        let first = git(root, &["rev-parse", "HEAD"]).unwrap().trim().to_owned();
        let second = "1111111111111111111111111111111111111111";
        let gitlink = format!("160000,{second},sub");
        git(root, &["update-index", "--add", "--cacheinfo", &gitlink]).unwrap();
        git(root, &["commit", "--quiet", "-m", "sub"]).unwrap();
        let moved = git(root, &["rev-parse", "HEAD"]).unwrap().trim().to_owned();
        git(root, &["config", "diff.submodule", "log"]).unwrap();
        git(root, &["config", "diff.ignoreSubmodules", "all"]).unwrap();
        let repo = Repo::open(root).unwrap();
        let patch = String::from_utf8(repo.patch(&first, &moved).unwrap()).unwrap();
        assert!(
            patch.contains(&format!("+Subproject commit {second}")),
            "{patch}"
        );
    }

    /// With `diff.context` set to 0 a patch's hunks have no line around them, and `git apply`
    /// refuses one that removes a line, even on the very files the patch was made from.
    #[test]
    fn a_patch_applies_whatever_context_the_config_asks_for() {
        let dir = TempDir::new("repo-patch-context");
        let root = dir.path();
        git(root, &["init", "--quiet"]).unwrap();
        let repo = Repo::open(root).unwrap();
        fs::write(root.join("a.txt"), "1\n2\n3\n4\n5\n6\n7\n8\n").unwrap();
        let fork = repo.commit_all("first").unwrap();
        let changed = "1\n2\nnew\n3\n4\n5\n7\n8\n";
        fs::write(root.join("a.txt"), changed).unwrap();
        let tip = repo.commit_all("second").unwrap();
        git(root, &["config", "diff.context", "0"]).unwrap();
        let patch = repo.patch(&fork, &tip).unwrap();
        git(root, &["checkout", "--quiet", &fork, "--", "a.txt"]).unwrap();
        repo.apply(&patch).unwrap();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), changed);
    }

    #[test]
    fn a_snapshot_another_holds_the_lock_on_keeps_its_index() {
        let dir = TempDir::new("repo-snapshot-locked");
        git(dir.path(), &["init", "--quiet"]).unwrap();
        let repo = Repo::open(dir.path()).unwrap();
        fs::write(dir.path().join("a.txt"), "a\n").unwrap();
        repo.snapshot().unwrap();
        let copies = repo.index_copies();
        let index = repo.snapshot_dir().join("index");
        let lock = repo.snapshot_dir().join("index.lock");
        fs::write(dir.path().join("a.txt"), "b\n").unwrap();
        fs::write(&lock, "").unwrap();

        let error = repo.snapshot().unwrap_err();
        assert!(matches!(&error, Error::Git { stderr, .. } if stderr.contains("index.lock")));
        assert!(index.exists(), "kept for the next snapshot");
        fs::remove_file(&lock).unwrap();
        repo.snapshot().unwrap();
        assert_eq!(repo.index_copies(), copies, "not copied again");
    }

    #[test]
    fn changed_paths_lists_added_deleted_modified_and_type_changed_files() {
        let dir = TempDir::new("repo-changed-paths");
        let root = dir.path();
        git(root, &["init", "--quiet"]).unwrap();
        git(root, &["config", "user.name", "Postil Test"]).unwrap();
        git(
            root,
            &["config", "user.email", "postil-test@example.invalid"],
        )
        .unwrap();
        let commit = || {
            git(root, &["add", "--all"]).unwrap();
            git(root, &["commit", "--quiet", "--message", "c"]).unwrap();
            Repo::open(root).unwrap().head().unwrap().unwrap()
        };
        fs::write(root.join("old.txt"), "the same text\n").unwrap();
        fs::write(root.join("edited.txt"), "before\n").unwrap();
        fs::write(root.join("link"), "a file\n").unwrap();
        let from = commit();

        // The moved file keeps its text, which git would call a rename; the new name has a
        // space and a letter that is not ASCII, which git quotes without `-z`.
        fs::remove_file(root.join("old.txt")).unwrap();
        fs::write(root.join("new é.txt"), "the same text\n").unwrap();
        fs::write(root.join("edited.txt"), "after\n").unwrap();
        fs::remove_file(root.join("link")).unwrap();
        std::os::unix::fs::symlink("edited.txt", root.join("link")).unwrap();
        let to = commit();

        let repo = Repo::open(root).unwrap();
        let changed: Vec<(Change, String)> = repo
            .changed_paths(&from, &to)
            .unwrap()
            .into_iter()
            .map(|changed| (changed.change, changed.path))
            .collect();
        assert_eq!(
            changed,
            [
                (Change::Modified, "edited.txt".to_owned()),
                (Change::TypeChanged, "link".to_owned()),
                (Change::Added, "new é.txt".to_owned()),
                (Change::Deleted, "old.txt".to_owned()),
            ]
        );
        assert!(repo.changed_paths(&to, &to).unwrap().is_empty());

        // A submodule added: a gitlink, which no file list holds.
        let gitlink = format!("160000,{to},vendor/sub");
        git(root, &["update-index", "--add", "--cacheinfo", &gitlink]).unwrap();
        git(root, &["commit", "--quiet", "--message", "sub"]).unwrap();
        let with_sub = repo.head().unwrap().unwrap();
        assert!(
            repo.changed_paths(&to, &with_sub).unwrap().is_empty(),
            "a submodule is left out"
        );
        let named = repo.changed_paths("HEAD~1", &to).unwrap_err();
        assert!(matches!(named, Error::BadRequest(_)), "{named:?}");
    }

    #[test]
    fn grep_keeps_paths_whole_caps_its_matches_and_refuses_a_bad_expression() {
        let dir = TempDir::new("repo-grep");
        let root = dir.path();
        git(root, &["init", "--quiet"]).unwrap();
        // Names git quotes without `-z` (a letter that is not ASCII) or that hold the field
        // separator git uses without it (a colon).
        fs::write(root.join("café.rs"), "let needle = 1;\n").unwrap();
        fs::write(root.join("a:b.txt"), "x\nneedle: here\n").unwrap();
        let many = "needle\n".repeat(MAX_SEARCH_MATCHES + 50);
        fs::write(root.join("many.txt"), &many).unwrap();
        git(root, &["add", "--all"]).unwrap();
        let repo = Repo::open(root).unwrap();

        let found = repo.grep("needle", true, false, Some("*.rs")).unwrap();
        assert_eq!(
            found,
            [SearchMatch {
                path: "café.rs".to_owned(),
                line: 1,
                column: 5,
                text: "let needle = 1;".to_owned(),
            }]
        );
        // A newline in a path, which `-z` writes as it is.
        fs::write(root.join("new\nline.txt"), "a needle\n").unwrap();
        git(root, &["add", "--all"]).unwrap();
        let newline = repo.grep("a needle", true, false, None).unwrap();
        assert_eq!(newline.len(), 1, "{newline:?}");
        assert_eq!(newline[0].path, "new\nline.txt");
        let colon = repo.grep("needle:", true, false, None).unwrap();
        assert_eq!(colon.len(), 1);
        assert_eq!((colon[0].path.as_str(), colon[0].line), ("a:b.txt", 2));

        let capped = repo.grep("NEEDLE", false, false, None).unwrap();
        assert_eq!(capped.len(), MAX_SEARCH_MATCHES);

        assert_eq!(repo.grep("absent", true, false, None).unwrap(), []);
        let bad = repo.grep("(", true, true, None).unwrap_err();
        assert!(matches!(bad, Error::BadRequest(_)), "{bad:?}");
        let bad = repo.grep("a{99999}", true, true, None).unwrap_err();
        assert!(matches!(bad, Error::BadRequest(_)), "{bad:?}");
        let empty = repo.grep("", true, false, None).unwrap_err();
        assert!(matches!(empty, Error::BadRequest(_)), "{empty:?}");
        // A broken repository fails git as fatally (128), but is no fault of the query.
        fs::write(root.join(".git/index"), "not an index").unwrap();
        let broken = repo.grep("needle", true, false, None).unwrap_err();
        assert!(matches!(broken, Error::Git { .. }), "{broken:?}");
    }

    /// A tracked file git cannot read leaves the search incomplete: with no match found, that
    /// is an error that names the file, not a claim that nothing matched.
    #[test]
    fn a_search_that_could_not_read_a_file_and_found_nothing_says_so() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new("repo-grep-unreadable");
        let root = dir.path();
        git(root, &["init", "--quiet"]).unwrap();
        fs::create_dir(root.join("locked")).unwrap();
        fs::write(root.join("locked/b.txt"), "hay\n").unwrap();
        fs::write(root.join("a.txt"), "hay\n").unwrap();
        git(root, &["add", "--all"]).unwrap();
        let repo = Repo::open(root).unwrap();
        let locked = root.join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let missing = repo.grep("absent", true, false, None);
        let found = repo.grep("hay", true, false, None);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

        let error = missing.unwrap_err();
        assert!(matches!(error, Error::Git { .. }), "{error:?}");
        assert!(error.to_string().contains("b.txt"), "{error}");
        // What it did find is still worth showing.
        let found = found.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "a.txt");
    }

    /// More of git's warnings than the message keeps (64 KiB) are still read to the end: a
    /// pipe closed early would kill git at its next warning, and lose what it found.
    #[test]
    fn a_search_past_a_flood_of_warnings_still_finds_its_matches() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new("repo-grep-flood");
        let root = dir.path();
        git(root, &["init", "--quiet"]).unwrap();
        fs::create_dir(root.join("locked")).unwrap();
        // Each unreadable file is a warning of about 200 bytes: 600 of them pass 64 KiB.
        let long = "x".repeat(160);
        for n in 0..600 {
            fs::write(root.join(format!("locked/{long}{n}.txt")), "hay\n").unwrap();
        }
        fs::write(root.join("z.txt"), "hay\n").unwrap();
        git(root, &["add", "--all"]).unwrap();
        let repo = Repo::open(root).unwrap();
        let locked = root.join("locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

        let found = repo.grep("hay", true, false, None);
        let missing = repo.grep("absent", true, false, None);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

        let found = found.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "z.txt");
        // With nothing found, git's words are the error: as much of them as is kept.
        let Err(Error::Git { stderr, .. }) = missing else {
            panic!("{missing:?}");
        };
        assert_eq!(stderr.len(), 64 * 1024);
    }

    /// Only git's last fatal line is read for words about the query: a warning, or a path in a
    /// message about the repository, may hold them too.
    #[test]
    fn only_git_s_fatal_line_says_a_search_s_query_was_at_fault() {
        assert!(names_the_query(
            "fatal: command line, 'a(': Unmatched ( or \\(\n"
        ));
        assert!(names_the_query(
            "warning: could not open x\nfatal: ../y: '../y' is outside repository at '/r'\n"
        ));
        assert!(!names_the_query(
            "warning: in /src/regex-engine/pattern.c\nfatal: index file corrupt\n"
        ));
        assert!(!names_the_query("error: unable to read the regex cache\n"));
    }

    /// A commit the repository does not have is told apart from a repository git cannot read:
    /// only the first is `NoSuchCommit`.
    #[test]
    fn a_commit_gone_is_no_such_commit_and_a_repository_gone_is_git_s_error() {
        let dir = TempDir::new("repo-files-at");
        git(dir.path(), &["init", "--quiet"]).unwrap();
        fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        let repo = Repo::open(dir.path()).unwrap();
        repo.commit_all("first").unwrap();
        let head = repo.head().unwrap().unwrap();
        assert!(repo.files_at(&head).unwrap().contains("a.txt"));

        let gone = repo
            .files_at("0123456789012345678901234567890123456789")
            .unwrap_err();
        assert!(matches!(gone, Error::NoSuchCommit { .. }), "{gone:?}");

        fs::rename(dir.path().join(".git"), dir.path().join("moved")).unwrap();
        let unread = repo
            .files_at("1123456789012345678901234567890123456789")
            .unwrap_err();
        assert!(matches!(unread, Error::Git { .. }), "{unread:?}");
    }

    /// A three-way apply merges into the working tree's tracked changes; one git cannot read
    /// is no conflict of the patch's, and is told apart from one. Nothing is applied.
    #[test]
    fn a_three_way_apply_that_cannot_read_the_working_tree_says_so_apart_from_a_conflict() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = TempDir::new("repo-apply-three-way");
        let root = dir.path();
        git(root, &["init", "--quiet"]).unwrap();
        fs::write(root.join("a.txt"), "one\n").unwrap();
        fs::write(root.join("secret.txt"), "mine\n").unwrap();
        let repo = Repo::open(root).unwrap();
        repo.commit_all("first").unwrap();
        let fork = repo.head().unwrap().unwrap();
        fs::write(root.join("a.txt"), "two\n").unwrap();
        repo.commit_all("second").unwrap();
        let tip = repo.head().unwrap().unwrap();
        let patch = repo.patch(&fork, &tip).unwrap();
        git(root, &["reset", "--hard", "--quiet", &fork]).unwrap();

        // A tracked file changed and then made unreadable.
        fs::write(root.join("secret.txt"), "changed\n").unwrap();
        fs::set_permissions(root.join("secret.txt"), fs::Permissions::from_mode(0o000)).unwrap();
        let refused = repo.apply_three_way(&patch);
        fs::set_permissions(root.join("secret.txt"), fs::Permissions::from_mode(0o644)).unwrap();
        let error = refused.unwrap_err();
        assert!(matches!(error, Error::ReadWorkingTree { .. }), "{error:?}");
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "one\n");

        repo.apply_three_way(&patch).unwrap();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "two\n");
    }

    #[test]
    fn parse_grep_line_needs_all_four_fields() {
        let found = parse_grep_line(b"a b\x003\x007\x00text: with\x00nul\n").unwrap();
        assert_eq!(
            (
                found.path.as_str(),
                found.line,
                found.column,
                found.text.as_str()
            ),
            ("a b", 3, 7, "text: with\u{0}nul")
        );
        assert!(parse_grep_line(b"path\x003\n").is_none());
        assert!(parse_grep_line(b"\x003\x007\x00t\n").is_none());
        assert!(parse_grep_line(b"p\x00x\x007\x00t\n").is_none());
        let long = [b"p\x001\x001\x00".as_slice(), "é".repeat(400).as_bytes()].concat();
        assert_eq!(parse_grep_line(&long).unwrap().text.chars().count(), 300);
    }

    #[test]
    fn statuses_skip_a_rename_s_source_in_either_column() {
        let dir = TempDir::new("repo-file-statuses");
        let root = dir.path();
        git(root, &["init", "--quiet"]).unwrap();
        git(root, &["config", "user.name", "Postil Test"]).unwrap();
        git(
            root,
            &["config", "user.email", "postil-test@example.invalid"],
        )
        .unwrap();
        // A source name whose third byte is inside a character: read as an entry of its own,
        // it was once sliced there and panicked.
        fs::write(root.join("aé.txt"), "the same text\n").unwrap();
        fs::write(root.join("staged.txt"), "staged text\n").unwrap();
        fs::write(root.join("kept.txt"), "kept\n").unwrap();
        git(root, &["add", "--all"]).unwrap();
        git(root, &["commit", "--quiet", "--message", "c"]).unwrap();

        // ` R`: moved in the working tree, the new name added with `add -N`.
        fs::rename(root.join("aé.txt"), root.join("b.txt")).unwrap();
        git(root, &["add", "-N", "b.txt"]).unwrap();
        // `R `: a staged rename.
        git(root, &["mv", "staged.txt", "moved.txt"]).unwrap();
        fs::write(root.join("kept.txt"), "edited\n").unwrap();
        fs::write(root.join("new.txt"), "new\n").unwrap();

        let statuses = Repo::open(root).unwrap().files_and_statuses().unwrap().1;
        let mut found: Vec<(&str, &str)> = statuses
            .iter()
            .map(|(path, code)| (path.as_str(), code.as_str()))
            .collect();
        found.sort_unstable();
        assert_eq!(
            found,
            [
                ("b.txt", "R"),
                ("kept.txt", "M"),
                ("moved.txt", "R"),
                ("new.txt", "?"),
            ]
        );
    }

    #[test]
    fn resolve_commit_gives_the_full_id_or_none_for_a_commit_the_repository_lacks() {
        let dir = TempDir::new("repo-resolve-commit");
        let root = dir.path();
        git(root, &["init", "--quiet"]).unwrap();
        git(root, &["config", "user.name", "Postil Test"]).unwrap();
        git(
            root,
            &["config", "user.email", "postil-test@example.invalid"],
        )
        .unwrap();
        git(
            root,
            &["commit", "--quiet", "--allow-empty", "--message", "c"],
        )
        .unwrap();
        let repo = Repo::open(root).unwrap();
        let head = repo.head().unwrap().unwrap();

        assert_eq!(repo.resolve_commit(&head[..7]).unwrap(), Some(head.clone()));
        let missing = "0".repeat(head.len());
        assert_eq!(repo.resolve_commit(&missing).unwrap(), None);
        let tree = git(root, &["rev-parse", "HEAD^{tree}"]).unwrap();
        let tree = repo.resolve_commit(tree.trim_end()).unwrap_err();
        assert!(matches!(tree, Error::Git { .. }), "not a commit: {tree:?}");
        let named = repo.resolve_commit("--all").unwrap_err();
        assert!(matches!(named, Error::BadRequest(_)), "{named:?}");
    }

    /// With `log.showSignature` set, `git log` writes what it makes of each signed commit's
    /// signature before the commit, on standard output: those lines are no commits.
    #[test]
    fn commits_between_lists_signed_commits_alone_whatever_the_config() {
        let dir = TempDir::new("repo-commits-signed");
        let root = dir.path().join("repo");
        fs::create_dir(&root).unwrap();
        let key = dir.path().join("key");
        let made = Command::new("ssh-keygen")
            .args(["-t", "ed25519", "-N", "", "-q", "-f"])
            .arg(&key)
            .status();
        if !made.is_ok_and(|status| status.success()) {
            eprintln!("skipped: no ssh-keygen to make a signing key with");
            return;
        }
        let public = fs::read_to_string(key.with_extension("pub")).unwrap();
        let signers = dir.path().join("signers");
        fs::write(&signers, format!("postil-test@example.invalid {public}")).unwrap();
        git(&root, &["init", "--quiet"]).unwrap();
        for (name, value) in [
            ("user.name", "Postil Test"),
            ("user.email", "postil-test@example.invalid"),
            ("gpg.format", "ssh"),
            // Not the signing program of the engineer's own config, which has no such key.
            ("gpg.ssh.program", "ssh-keygen"),
            ("user.signingKey", key.to_str().unwrap()),
            ("gpg.ssh.allowedSignersFile", signers.to_str().unwrap()),
            ("log.showSignature", "true"),
        ] {
            git(&root, &["config", name, value]).unwrap();
        }
        let repo = Repo::open(&root).unwrap();
        let signed = |message: &str| {
            let args = ["commit", "--quiet", "--allow-empty", "-S", "-m", message];
            git(&root, &args)
        };
        // A git that cannot sign with an ssh key (before 2.34) has nothing to show here.
        if let Err(error) = signed("first") {
            eprintln!("skipped: git cannot sign with an ssh key: {error}");
            return;
        }
        let commit = |message: &str| {
            signed(message).unwrap();
            repo.head().unwrap().unwrap()
        };
        let first = repo.head().unwrap().unwrap();
        commit("second");
        let third = commit("third");
        let listed = repo.commits_between(&first, &third, 5).unwrap();
        let subjects: Vec<&str> = listed
            .iter()
            .filter_map(|line| line.split_once(' '))
            .map(|(_, subject)| subject)
            .collect();
        assert_eq!(subjects, ["third", "second"], "{listed:?}");
    }

    #[test]
    fn files_and_statuses_matches_files_across_renames_and_untracked() {
        let dir = TempDir::new("repo-files-and-statuses");
        let root = dir.path();
        git(root, &["init", "--quiet"]).unwrap();
        git(root, &["config", "user.name", "Postil Test"]).unwrap();
        git(
            root,
            &["config", "user.email", "postil-test@example.invalid"],
        )
        .unwrap();
        fs::write(root.join("kept.txt"), "hello\n").unwrap();
        fs::write(root.join("old.txt"), "move me\n").unwrap();
        git(root, &["add", "."]).unwrap();
        git(root, &["commit", "--quiet", "--message", "init"]).unwrap();

        fs::write(root.join("kept.txt"), "changed\n").unwrap();
        fs::write(root.join("new.txt"), "untracked\n").unwrap();
        git(root, &["mv", "old.txt", "moved.txt"]).unwrap();

        let repo = Repo::open(root).unwrap();
        let expected_files = repo.files().unwrap();
        let (files, statuses) = repo.files_and_statuses().unwrap();
        assert_eq!(files, expected_files);
        let mut found: Vec<(&str, &str)> = statuses
            .iter()
            .map(|(path, code)| (path.as_str(), code.as_str()))
            .collect();
        found.sort_unstable();
        assert_eq!(
            found,
            [("kept.txt", "M"), ("moved.txt", "R"), ("new.txt", "?")]
        );
    }
}
