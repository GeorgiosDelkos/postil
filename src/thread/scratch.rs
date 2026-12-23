//! A copy of a thread's work at one commit, for a program that must not touch the thread: what it
//! writes, leaves behind or is stopped in the middle of stays in the copy. The copy is a worktree
//! beside the thread's, on no branch, with the thread's build folders cloned into it, and goes
//! when it is let go. One a crash left is freed as the repository opens ([`super::sweep`]).

use std::fs::{self, File};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::Result;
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
    /// Held while the copy is in use, so that no window sweeps it.
    _held: Option<File>,
}

impl<'a> Scratch<'a> {
    /// Copies the work of `thread` as its commit `commit` holds it. Takes as long as a checkout,
    /// and seconds for a large build folder.
    ///
    /// # Errors
    ///
    /// As [`Repo::add_worktree`]. A build folder that cannot be cloned is left out.
    pub(crate) fn of(
        repo: &'a Repo,
        home: &'a Path,
        thread: &Thread,
        commit: &str,
    ) -> Result<Self> {
        /// Tells the copies this process makes apart.
        static MADE: AtomicU64 = AtomicU64::new(0);

        let name = format!(
            "{}{MARK}{}-{}",
            thread.id.to_lowercase(),
            std::process::id(),
            MADE.fetch_add(1, Ordering::Relaxed)
        );
        let path = thread.path.with_file_name(name);
        let checkout = Checkout::Detached { commit };
        if thread.untrusted {
            repo.add_worktree_untrusted(&path, checkout)?;
        } else {
            repo.add_worktree(&path, checkout)?;
        }

        let copy = Self {
            repo,
            home,
            _held: hold(&path),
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

    /// Gives the copy the submodules and the build folders `from`, the thread copied, has.
    fn fill(&self, from: &Thread) {
        let path = &self.thread.path;
        // As in a thread's own worktree, an untrusted one gets none (`thread::make`).
        if !from.untrusted
            && let Ok(tree) = Repo::open(path)
        {
            drop(tree.update_submodules());
        }

        let folders = thread::open(self.repo, self.home, from)
            .and_then(|tree| tree.ignored_folders())
            .unwrap_or_default();
        for name in folders {
            let to = path.join(&name);
            if to.symlink_metadata().is_err() && thread::inside(path, &to) {
                drop(thread::clone_or_copy(&from.path.join(&name), &to));
            }
        }
    }
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        // One that cannot be freed now goes when the repository opens again.
        if let Ok(Some(trashed)) = thread::free_checked(self.repo, self.home, &self.thread) {
            trashed.delete_later();
        }
    }
}

/// The lock on the copy at `path`: on its `.git` file, which is there as long as the copy is.
fn hold(path: &Path) -> Option<File> {
    let file = File::open(path.join(".git")).ok()?;
    file.try_lock().ok()?;

    Some(file)
}

/// Whether the folder at `path` is a copy no process uses, one a crash left.
pub(super) fn left_behind(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().contains(MARK))
        && fs::exists(path.join(".git")).is_ok_and(|there| there)
        && hold(path).is_some()
}
