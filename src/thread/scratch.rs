//! A copy of a thread's work at one commit, for a program that must not touch the thread: what it
//! writes, leaves behind or is stopped in the middle of stays in the copy. The copy is a worktree
//! beside the thread's, on no branch, with the thread's build folders cloned into it, and goes
//! when it is let go. One a crash left is freed as the repository opens ([`super::sweep`]).

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::{Error, Result, error_chain};
use crate::repo::{Checkout, Repo};
use crate::thread::{self, Thread};

/// What the name of a copy's folder holds, and a thread's never does (`r12`).
const MARK: &str = "-check-";

/// A copy, freed when dropped.
#[derive(Debug)]
pub(crate) struct Scratch<'a> {
    repo: &'a Repo,
    home: &'a Path,
    /// The thread, its path the copy's and its branch none.
    thread: Thread,
    /// What the thread has and the copy was not given, each with the reason.
    lacks: Vec<String>,
    /// Held from before the copy is made until it is freed, so that no window sweeps it.
    held: Held,
}

impl<'a> Scratch<'a> {
    /// Copies the work of `thread` as its commit `commit` holds it. Takes as long as a checkout,
    /// and seconds for a large build folder.
    ///
    /// # Errors
    ///
    /// As [`Repo::add_worktree`], and [`Error::WriteWorktree`] when its lock cannot be taken: a
    /// copy without one could be swept while in use. A build folder that cannot be cloned is left
    /// out ([`Scratch::lacks`]).
    pub(crate) fn of(
        repo: &'a Repo,
        home: &'a Path,
        thread: &Thread,
        commit: &str,
    ) -> Result<Self> {
        /// Tells the copies this process makes apart.
        static MADE: AtomicU64 = AtomicU64::new(0);

        let name = format!(
            "{}{MARK}{}-{}-{}",
            thread.id.to_lowercase(),
            std::process::id(),
            // A process that reuses a crashed one's id meets no copy of its.
            thread::now(),
            MADE.fetch_add(1, Ordering::Relaxed)
        );
        let path = thread.path.with_file_name(&name);
        let held = Held::take(repo, &name)?;
        let checkout = Checkout::Detached { commit };
        let added = if thread.untrusted {
            repo.add_worktree_untrusted(&path, checkout)
        } else {
            repo.add_worktree(&path, checkout)
        };
        if let Err(error) = added {
            held.let_go();

            return Err(error);
        }

        let mut copy = Self {
            repo,
            home,
            lacks: Vec::new(),
            held,
            thread: Thread {
                path,
                branch: String::new(),
                ..thread.clone()
            },
        };
        copy.fill(thread);

        Ok(copy)
    }

    /// The copy, as a thread of its own path and no branch.
    pub(crate) const fn thread(&self) -> &Thread {
        &self.thread
    }

    /// What the thread has and the copy was not given, each with the reason.
    pub(crate) fn lacks(&self) -> &[String] {
        &self.lacks
    }

    /// Gives the copy the submodules and the build folders `from`, the thread copied, has.
    fn fill(&mut self, from: &Thread) {
        let path = &self.thread.path;
        // As in a thread's own worktree, an untrusted one gets none (`thread::make`).
        if from.untrusted {
            if path.join(".gitmodules").exists() {
                self.lacks
                    .push("submodules: skipped, as its agents run in a sandbox".to_owned());
            }
        } else if let Err(error) = Repo::open(path).and_then(|tree| tree.update_submodules()) {
            self.lacks
                .push(format!("submodules: {}", error_chain(&error)));
        }

        let folders = thread::open(self.repo, self.home, from)
            .and_then(|tree| tree.ignored_folders())
            .unwrap_or_default();
        for name in folders {
            let (theirs, to) = (from.path.join(&name), path.join(&name));
            if theirs.join("pyvenv.cfg").exists() {
                // It names its own absolute path: a program in the copy that used it would run,
                // and install into, what the thread has.
                self.lacks
                    .push(format!("{name}: a Python virtual environment"));
            } else if to.symlink_metadata().is_err()
                && thread::inside(path, &to)
                && let Err(error) = thread::clone_or_copy(&theirs, &to)
            {
                self.lacks.push(format!("{name}: {error}"));
            }
        }
    }
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        // One that cannot be freed now goes when the repository opens again.
        if let Ok(Some(trashed)) = thread::free_checked(self.repo, self.home, &self.thread) {
            trashed.delete_later();
            self.held.let_go();
        }
    }
}

/// The lock on one copy, a file of its own by the copy's name, so that it is held before the
/// copy's folder is there. Let go when dropped, or when its process ends.
#[derive(Debug)]
pub(super) struct Held {
    _lock: File,
    path: PathBuf,
}

impl Held {
    /// Takes the lock on the copy named `name`, which nobody else looks for yet.
    fn take(repo: &Repo, name: &str) -> Result<Self> {
        let path = lock_path(repo, name)?;
        let failed = |source| Error::WriteWorktree {
            path: path.clone(),
            source,
        };
        fs::create_dir_all(path.parent().expect("the lock is in a folder")).map_err(failed)?;
        let lock = File::create(&path).map_err(failed)?;
        lock.lock().map_err(failed)?;

        Ok(Self { _lock: lock, path })
    }

    /// Removes the lock's file, once the copy it is for is gone.
    pub(super) fn let_go(&self) {
        drop(fs::remove_file(&self.path));
    }
}

/// Where the lock on the copy named `name` is.
fn lock_path(repo: &Repo, name: &str) -> Result<PathBuf> {
    let folder = repo.common_dir()?.join("postil").join("copies");

    Ok(folder.join(format!("{name}.lock")))
}

/// A folder beside the threads' worktrees, as the sweep finds it.
pub(super) enum Found {
    /// No copy: a thread's, or one with no thread.
    Worktree,
    /// A copy a process uses.
    InUse,
    /// A copy a crash left, held for the caller to free.
    Left(Held),
}

/// What the folder at `path` is.
pub(super) fn find(repo: &Repo, path: &Path) -> Found {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if !name.contains(MARK) {
        return Found::Worktree;
    }

    // Taken before its copy was made, the lock is free only once its process is gone.
    let Ok(path) = lock_path(repo, &name) else {
        return Found::InUse;
    };
    let options = File::options().create(true).append(true).open(&path);

    match options.map(|lock| (lock.try_lock().is_ok(), lock)) {
        Ok((true, lock)) => Found::Left(Held { _lock: lock, path }),
        _ => Found::InUse,
    }
}
