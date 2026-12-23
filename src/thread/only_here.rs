//! What a thread's worktree holds that is nowhere else, and that [`super::check`] does not refuse
//! over: files git ignores that no build makes again, and commits in its submodules. Postil frees
//! no such worktree of itself, and names what is there on the thread's page, since Apply and
//! Discard delete it (docs/design.md, "The safety check").

use std::fs;
use std::path::Path;

use crate::error::Result;
use crate::repo::Repo;
use crate::thread::{self, Thread};

/// The folders a build, a package manager or a test run makes again, by name.
const REBUILT_FOLDERS: [&str; 27] = [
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
    "node_modules",
    "out",
    "target",
    "test-results",
    "venv",
];

/// The files the system or a tool writes for itself, by the end of their names.
const REBUILT_FILES: [&str; 7] = [
    ".DS_Store",
    ".class",
    ".coverage",
    ".eslintcache",
    ".o",
    ".pyc",
    ".tsbuildinfo",
];

/// The largest file read to tell whether the engineer's working tree holds the same one.
const COMPARED: u64 = 1024 * 1024;

/// What the worktree of `thread` holds that is nowhere else, as paths from its root, a folder's
/// with its trailing `/`, and a submodule's named as one. Empty with no worktree on disk. An
/// ignored folder the engineer's own working tree has is left out: Postil cloned it from there.
/// Opens the worktree only through [`thread::open`].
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
    found.retain(|entry| !made_again(entry) && !held_by(repo.root(), &thread.path, entry));

    // A commit an agent made in a submodule is in the worktree's own copy of it: whether it was
    // pushed too is not asked, as git run in there would read a config the agent may write.
    if let Some(head) = tree.head()? {
        let moved = tree.submodules_moved(&thread.fork, &head)?;
        let here = moved
            .into_iter()
            .filter(|path| thread.path.join(path).join(".git").exists());
        found.extend(here.map(|path| format!("commits in the submodule {path}")));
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

/// Whether the working tree at `root` holds the ignored `entry` of the worktree at `path` too: a
/// folder of the same name, or a file of the same bytes. A symlink holds nothing of its own.
pub(super) fn held_by(root: &Path, path: &Path, entry: &str) -> bool {
    let (theirs, here) = (root.join(entry), path.join(entry));
    if entry.ends_with('/') {
        return theirs.is_dir();
    }

    let (Ok(theirs_is), Ok(here_is)) = (theirs.symlink_metadata(), here.symlink_metadata()) else {
        return here.is_symlink();
    };
    if here_is.is_symlink() {
        return true;
    }

    theirs_is.is_file()
        && here_is.is_file()
        && theirs_is.len() == here_is.len()
        && here_is.len() <= COMPARED
        && matches!((fs::read(theirs), fs::read(here)), (Ok(a), Ok(b)) if a == b)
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
        fs::create_dir(root.path().join("data")).unwrap();
        std::os::unix::fs::symlink("nowhere", tree.path().join("link")).unwrap();

        let held = |entry: &str| held_by(root.path(), tree.path(), entry);
        assert!(held("same") && held("data/") && held("link"));
        assert!(!held("other") && !held("new") && !held("mine/"));
    }
}
