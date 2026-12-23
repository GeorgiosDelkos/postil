//! What a thread's worktree holds that is nowhere else, and that [`super::check`] does not refuse
//! over: files git ignores that no build makes again, and commits in its submodules. Postil frees
//! no such worktree of itself, and names what is there on the thread's page, since Apply and
//! Discard delete it (docs/design.md, "The safety check").

use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use crate::error::Result;
use crate::repo::Repo;
use crate::thread::{self, Mode, Thread};

/// The folders a build, a package manager or a test run makes again, by name.
const REBUILT_FOLDERS: [&str; 30] = [
    ".build",
    ".cache",
    ".gradle",
    ".mypy_cache",
    ".next",
    ".nuxt",
    ".nyc_output",
    ".parcel-cache",
    ".pytest_cache",
    ".ruff_cache",
    ".svelte-kit",
    ".terraform",
    ".tox",
    ".turbo",
    ".venv",
    "DerivedData",
    "Pods",
    "__pycache__",
    "bower_components",
    "build",
    "coverage",
    "dist",
    "htmlcov",
    "mutants.out",
    "node_modules",
    "out",
    "playwright-report",
    "target",
    "test-results",
    "venv",
];

/// The files the system or a tool writes for itself, by the end of their names.
const REBUILT_FILES: [&str; 10] = [
    ".DS_Store",
    ".class",
    ".coverage",
    ".eslintcache",
    ".log",
    ".o",
    ".pyc",
    ".swp",
    ".tmp",
    ".tsbuildinfo",
];

/// How much of two files is compared at a time.
const PIECE: usize = 64 * 1024;

/// What the worktree of `thread` holds that is nowhere else, as paths from its root, a folder's
/// with its trailing `/`, and a submodule's named as one. Empty with no worktree on disk. An
/// ignored folder Postil cloned from the engineer's own working tree is left out, and so is a
/// submodule's commit their own copy of the submodule has. Opens the worktree only through
/// [`thread::open`].
///
/// # Errors
///
/// As [`thread::open`], and the git errors.
pub(crate) fn only_here(repo: &Repo, home: &Path, thread: &Thread) -> Result<Vec<String>> {
    if !thread.path.is_dir() {
        return Ok(Vec::new());
    }

    let tree = thread::open(repo, home, thread)?;
    let mut found = tree.ignored_entries()?;
    found.retain(|entry| !made_again(entry));
    drop_held(repo, thread, &mut found)?;

    // A commit an agent made in a submodule is in the worktree's own copy of it: whether it was
    // pushed too is asked of the engineer's copy alone, as git run in the worktree's would read a
    // config the agent may write.
    if let Some(head) = tree.head()? {
        let moved = tree.submodules_moved(&thread.fork, &head)?;
        let here = moved.into_iter().filter(|(path, commit)| {
            thread.path.join(path).join(".git").exists() && !repo.submodule_has(path, commit)
        });
        found.extend(here.map(|(path, _)| format!("commits in the submodule {path}")));
    }

    Ok(found)
}

/// Whether the ignored `entry`, a folder's with its trailing `/`, is one a tool makes again.
pub(super) fn made_again(entry: &str) -> bool {
    if let Some(folder) = entry.strip_suffix('/') {
        let name = folder.rsplit('/').next().unwrap_or(folder);

        return REBUILT_FOLDERS.contains(&name);
    }

    REBUILT_FILES.iter().any(|end| entry.ends_with(end))
}

/// Drops from `entries`, ignored in the worktree of `thread`, those the working tree of `repo`
/// holds too: a folder cloned from there, or a file of the same bytes.
///
/// # Errors
///
/// The git error when the ignored folders of `repo` cannot be listed.
pub(super) fn drop_held(repo: &Repo, thread: &Thread, entries: &mut Vec<String>) -> Result<()> {
    // A thread that only reads is given no folder (`thread::make`). git is asked for the
    // engineer's only when there is one to look for.
    let cloned = if thread.mode == Mode::Work && entries.iter().any(|entry| entry.ends_with('/')) {
        repo.ignored_folders()?
    } else {
        Vec::new()
    };
    entries.retain(|entry| match entry.strip_suffix('/') {
        Some(folder) => !cloned.iter().any(|name| name == folder),
        None => !same_file(&repo.root().join(entry), &thread.path.join(entry)),
    });

    Ok(())
}

/// Whether `theirs` holds the same bytes as the file `here`. A symlink holds nothing of its own.
fn same_file(theirs: &Path, here: &Path) -> bool {
    let (Ok(theirs_is), Ok(here_is)) = (theirs.symlink_metadata(), here.symlink_metadata()) else {
        return here.is_symlink();
    };
    if here_is.is_symlink() {
        return true;
    }

    theirs_is.is_file()
        && here_is.is_file()
        && theirs_is.len() == here_is.len()
        && same_bytes(theirs, here).unwrap_or(false)
}

/// Whether the files at `one` and `other` hold the same bytes, read a piece at a time, as a local
/// database can be large.
fn same_bytes(one: &Path, other: &Path) -> io::Result<bool> {
    let mut one = BufReader::with_capacity(PIECE, File::open(one)?);
    let mut other = BufReader::with_capacity(PIECE, File::open(other)?);
    loop {
        let (a, b) = (one.fill_buf()?, other.fill_buf()?);
        let read = a.len().min(b.len());
        if read == 0 {
            return Ok(a.is_empty() && b.is_empty());
        }
        if a[..read] != b[..read] {
            return Ok(false);
        }
        one.consume(read);
        other.consume(read);
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn build_output_is_made_again_and_anything_else_is_not() {
        for entry in [
            "target/",
            "web/node_modules/",
            "a/__pycache__/",
            ".DS_Store",
            "a/b.pyc",
            "logs/dev.log",
        ] {
            assert!(made_again(entry), "{entry}");
        }
        for entry in [
            ".env",
            "data/",
            "notes/",
            "dev.sqlite",
            "target",
            "targets/",
        ] {
            assert!(!made_again(entry), "{entry}");
        }
    }

    #[test]
    fn a_file_is_held_elsewhere_only_with_the_same_bytes() {
        let (root, tree) = (
            TempDir::new("only-here-root"),
            TempDir::new("only-here-tree"),
        );
        let put = |dir: &TempDir, name: &str, text: &str| {
            fs::write(dir.path().join(name), text).unwrap();
        };
        put(&root, "same", "a");
        put(&tree, "same", "a");
        put(&root, "other", "a");
        put(&tree, "other", "b");
        put(&tree, "new", "a");
        let long = "x".repeat(3 * PIECE);
        put(&root, "long", &long);
        put(&tree, "long", &long);
        put(&root, "tail", &format!("{long}a"));
        put(&tree, "tail", &format!("{long}b"));
        std::os::unix::fs::symlink("nowhere", tree.path().join("link")).unwrap();

        let held = |name: &str| same_file(&root.path().join(name), &tree.path().join(name));
        assert!(held("same") && held("long") && held("link"));
        assert!(!held("other") && !held("tail") && !held("new"));
    }
}
