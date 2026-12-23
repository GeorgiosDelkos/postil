//! What a thread's worktree holds that is nowhere else, and that [`super::check`] does not refuse
//! over: files git ignores that no build makes again, and commits in its submodules. Postil frees
//! no such worktree of itself, and names what is there on the thread's page, since Apply and
//! Discard delete it (docs/design.md, "The safety check").

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::Path;

use crate::error::{Error, Result};
use crate::repo::Repo;
use crate::thread::{self, Thread};

/// The folders a build, a package manager or a test run makes again, by name.
const REBUILT_FOLDERS: [&str; 39] = [
    ".angular",
    ".build",
    ".cache",
    ".eggs",
    ".gradle",
    ".hypothesis",
    ".ipynb_checkpoints",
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
    ".vite",
    "DerivedData",
    "Pods",
    "__pycache__",
    "bower_components",
    "build",
    "coverage",
    "dist",
    "htmlcov",
    "logs",
    "mutants.out",
    "mutants.out.old",
    "node_modules",
    "out",
    "playwright-report",
    "target",
    "test-results",
    "venv",
    "wheels",
    "xcuserdata",
];

/// What the name of a file, or of a folder, the system or a tool makes for itself ends with.
const REBUILT_ENDS: [&str; 17] = [
    ".DS_Store",
    ".class",
    ".coverage",
    ".egg-info",
    ".eslintcache",
    ".log",
    ".o",
    ".profdata",
    ".profraw",
    ".pyc",
    ".swp",
    ".tmp",
    ".tsbuildinfo",
    "coverage.xml",
    "install-state.gz",
    "lcov.info",
    "next-env.d.ts",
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
    let unmade = |path: &Path| {
        let mut entries = Repo::open(path)?.ignored_entries()?;
        entries.retain(|entry| !made_again(entry) && !empty_folder(path, entry));

        Ok::<_, Error>(entries)
    };
    let mut found = tree.ignored_entries()?;
    found.retain(|entry| !made_again(entry) && !empty_folder(&thread.path, entry));

    // Whatever `.gitmodules` says: a repository the agent made in the worktree is committed as a
    // submodule with no word there.
    let submodules = match tree.head()? {
        Some(head) => tree.submodules_at(&head)?,
        None => Vec::new(),
    };
    let submodules: Vec<_> = submodules
        .into_iter()
        .filter(|(path, _)| thread.path.join(path).join(".git").exists())
        .collect();
    // git lists nothing of a submodule from outside it. An untrusted worktree is given none, and
    // Postil's git does not run in one its agent made.
    if !thread.untrusted {
        for (path, _) in &submodules {
            let entries = unmade(&thread.path.join(path))?;
            found.extend(entries.iter().map(|entry| format!("{path}/{entry}")));
        }
    }

    drop_held(repo, thread, &mut found);

    // A commit an agent made in a submodule is in the worktree's own copy of it: whether it was
    // pushed too is asked of the engineer's copy alone. One the thread started with is GitHub's.
    // A worktree no thread names has no start, and is not trusted to be read: each of its
    // submodules counts.
    let orphan = thread.fork.is_empty();
    let started = if submodules.is_empty() || orphan {
        Vec::new()
    } else {
        tree.submodules_at(&thread.fork)?
    };
    let here = submodules
        .into_iter()
        .filter(|at| orphan || !started.contains(at) && !repo.submodule_has(&at.0, &at.1));
    found.extend(here.map(|(path, _)| format!("commits in the submodule {path}")));

    Ok(found)
}

/// Whether the ignored `entry` of the worktree at `path` is a folder with nothing in it.
fn empty_folder(path: &Path, entry: &str) -> bool {
    entry.ends_with('/')
        && fs::read_dir(path.join(entry)).is_ok_and(|mut entries| entries.next().is_none())
}

/// Whether the ignored `entry`, a folder's with its trailing `/`, is one a tool makes again, or is
/// in a folder of that kind. A `.env` file never is, wherever it is.
pub(super) fn made_again(entry: &str) -> bool {
    let (above, name) = match entry.strip_suffix('/') {
        Some(folder) => (folder, folder.rsplit('/').next().unwrap_or(folder)),
        None => entry.rsplit_once('/').unwrap_or(("", entry)),
    };

    if name.starts_with(".env") && !entry.ends_with('/') {
        return false;
    }

    REBUILT_ENDS.iter().any(|end| name.ends_with(end))
        || above.split('/').any(|name| REBUILT_FOLDERS.contains(&name))
}

/// Drops from `entries`, ignored in the worktree of `thread`, those the working tree of `repo`
/// holds too: a folder Postil cloned from there, or a file of the same bytes.
pub(super) fn drop_held(repo: &Repo, thread: &Thread, entries: &mut Vec<String>) {
    entries.retain(|entry| match entry.strip_suffix('/') {
        Some(folder) => !thread.cloned.iter().any(|name| name == folder),
        None => !same_file(&repo.root().join(entry), &thread.path.join(entry)),
    });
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
            "build/static/app.js",
            "src/tool.egg-info/",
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
            "target.d/.env",
            "build/.env.local",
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
