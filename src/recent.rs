//! The engineer's projects, the one opened last first, kept in `<config dir>/recent.json` for
//! the welcome screen. The Hub follows these projects and no others (`Site::link_projects`), so
//! none falls off the list by itself: each stays until the engineer removes it.
//!
//! Unlike `review.json`, this list is the app's own convenience, not the engineer's work: a
//! file that cannot be read or parsed counts as an empty list, and the next open replaces
//! it. The exception is a file a newer Postil wrote: it reads as empty here and is never
//! replaced, so running an older build does not wipe the newer one's list. Every change is made
//! under the file's lock (`recent.lock`), so two windows do not lose each other's projects.

use std::fs::File;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::files::{Stored, load_versioned, save_json_relaxed};
use crate::hub::canonical_or_raw;

/// The format version this build reads and writes.
const VERSION: u32 = 1;

/// How many projects an older Postil kept, dropping the oldest. A list of exactly as many may be
/// one it cut, and so miss a project the Hub still follows.
pub(crate) const OLD_LIMIT: usize = 10;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RecentFile {
    version: u32,
    /// Working tree roots, the one opened last first, each at most once.
    projects: Vec<String>,
}

/// The projects' roots, the one opened last first. Empty when the file is missing, unreadable, or
/// from a newer build (see the module docs).
pub(crate) fn list(file: &Path) -> Vec<String> {
    match load_versioned::<RecentFile>(file, VERSION) {
        Stored::Current(recent) => recent.projects,
        Stored::Newer | Stored::Nothing => Vec::new(),
    }
}

/// Puts `root` first in the list, removing an older entry for it.
///
/// A root that is not UTF-8 is not recorded: the list is JSON and the page could not show it.
/// Nothing is recorded over a list from a newer build either (see the module docs).
///
/// # Errors
///
/// [`Error::WriteRecent`] when the file cannot be written.
pub(crate) fn record(file: &Path, root: &Path) -> Result<()> {
    let Some(root) = root.to_str() else {
        return Ok(());
    };

    let _held = lock(file);
    let mut projects = match load_versioned::<RecentFile>(file, VERSION) {
        Stored::Current(recent) => recent.projects,
        Stored::Nothing => Vec::new(),
        Stored::Newer => return Ok(()),
    };
    projects.retain(|project| project != root);
    projects.insert(0, root.to_owned());

    save(file, projects)
}

/// Puts `root`, a repository followed from the Hub and not opened, last in the list, unless the
/// list holds it: the first stays the project opened last, which a start may reopen.
///
/// A root that is not UTF-8, or a list from a newer build, is left alone, as by [`record`].
///
/// # Errors
///
/// [`Error::WriteRecent`] when the file cannot be written.
pub(crate) fn add(file: &Path, root: &Path) -> Result<()> {
    let Some(root) = root.to_str() else {
        return Ok(());
    };

    let _held = lock(file);
    let mut projects = match load_versioned::<RecentFile>(file, VERSION) {
        Stored::Current(recent) => recent.projects,
        Stored::Nothing => Vec::new(),
        Stored::Newer => return Ok(()),
    };
    if projects.iter().any(|project| project == root) {
        return Ok(());
    }

    projects.push(root.to_owned());

    save(file, projects)
}

/// The list the Hub is to follow, or `None` when a newer build wrote it, which says nothing
/// here. A list that is missing or cannot be read is made again from `followed`, the
/// repositories the Hub lists, so a damaged file does not empty the Hub too.
///
/// # Errors
///
/// [`Error::WriteRecent`] when the list made again cannot be written.
pub(crate) fn list_or_restore(file: &Path, followed: &[String]) -> Result<Option<Vec<String>>> {
    let _held = lock(file);
    match load_versioned::<RecentFile>(file, VERSION) {
        Stored::Current(recent) => Ok(Some(recent.projects)),
        Stored::Newer => Ok(None),
        Stored::Nothing => {
            if !followed.is_empty() {
                save(file, followed.to_vec())?;
            }

            Ok(Some(followed.to_vec()))
        }
    }
}

/// Removes `path` from the list, and any entry that names the same folder another way. Nothing
/// is written when the list is missing, from a newer build, or does not hold `path`.
///
/// # Errors
///
/// [`Error::WriteRecent`] when the file cannot be written.
pub(crate) fn remove(file: &Path, path: &str) -> Result<()> {
    let _held = lock(file);
    let mut projects = match load_versioned::<RecentFile>(file, VERSION) {
        Stored::Current(recent) => recent.projects,
        Stored::Nothing | Stored::Newer => return Ok(()),
    };
    let before = projects.len();
    let canonical = canonical_or_raw(path);

    projects.retain(|project| project != path && canonical_or_raw(project) != canonical);
    if projects.len() == before {
        return Ok(());
    }

    save(file, projects)
}

/// Takes the list's lock for a change, held until the change is saved. `None` when it cannot be
/// had: the change is then made all the same, as one Postil alone would.
fn lock(file: &Path) -> Option<File> {
    crate::files::lock(&file.with_extension("lock")).ok()
}

/// Writes `projects` as the list in `file`.
fn save(file: &Path, projects: Vec<String>) -> Result<()> {
    let recent = RecentFile {
        version: VERSION,
        projects,
    };

    save_json_relaxed(file, &recent).map_err(|source| Error::WriteRecent {
        path: file.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fs;

    use crate::testing::TempDir;

    #[test]
    fn newest_first_each_once_and_none_falls_off() {
        let dir = TempDir::new("recent-order");
        let file = dir.path().join("recent.json");
        for index in 0..12 {
            record(&file, Path::new(&format!("/p/{index}"))).unwrap();
        }

        record(&file, Path::new("/p/5")).unwrap();

        let projects = list(&file);
        assert_eq!(projects.len(), 12);
        assert_eq!(projects[0], "/p/5");
        assert_eq!(projects[1], "/p/11");
        assert_eq!(
            projects.iter().filter(|project| *project == "/p/5").count(),
            1
        );
        assert_eq!(projects[11], "/p/0", "the oldest stays");
    }

    #[test]
    fn projects_written_at_the_same_moment_are_all_kept() {
        let dir = TempDir::new("recent-lock");
        let file = dir.path().join("recent.json");
        std::thread::scope(|scope| {
            for writer in 0..4 {
                let file = &file;
                scope.spawn(move || {
                    for index in 0..10 {
                        record(file, Path::new(&format!("/p/{writer}/{index}"))).unwrap();
                    }
                });
            }
        });

        assert_eq!(list(&file).len(), 40);
    }

    #[test]
    fn a_repository_followed_from_the_hub_is_listed_last_and_once() {
        let dir = TempDir::new("recent-add");
        let file = dir.path().join("recent.json");
        record(&file, Path::new("/p/opened")).unwrap();

        add(&file, Path::new("/p/followed")).unwrap();
        add(&file, Path::new("/p/followed")).unwrap();
        add(&file, Path::new("/p/opened")).unwrap();

        assert_eq!(list(&file), ["/p/opened", "/p/followed"]);
    }

    #[test]
    fn only_a_missing_or_broken_list_is_made_again_from_what_the_hub_follows() {
        let dir = TempDir::new("recent-restore");
        let file = dir.path().join("recent.json");
        let followed = ["/p/hub".to_owned()];
        let restored = || list_or_restore(&file, &followed).unwrap();

        assert_eq!(restored().unwrap(), followed);
        assert_eq!(list(&file), followed);

        fs::write(&file, "{ not json").unwrap();
        assert_eq!(restored().unwrap(), followed);
        assert_eq!(list(&file), followed);

        remove(&file, "/p/hub").unwrap();
        assert!(restored().unwrap().is_empty(), "emptied on purpose");

        fs::write(&file, r#"{"version": 2, "projects": []}"#).unwrap();
        assert_eq!(restored(), None, "a newer build's");
    }

    #[test]
    fn a_broken_file_reads_as_empty_and_is_replaced_by_the_next_open() {
        let dir = TempDir::new("recent-broken");
        let file = dir.path().join("recent.json");
        fs::write(&file, "{ not json").unwrap();
        assert_eq!(list(&file), Vec::<String>::new());

        record(&file, Path::new("/p/a")).unwrap();
        assert_eq!(list(&file), ["/p/a"]);
    }

    #[test]
    fn a_list_from_a_newer_build_is_neither_read_nor_replaced() {
        let dir = TempDir::new("recent-newer");
        let file = dir.path().join("recent.json");
        let newer = r#"{"version": 2, "projects": [{"path": "/p/a", "pinned": true}]}"#;
        fs::write(&file, newer).unwrap();

        assert_eq!(list(&file), Vec::<String>::new());
        record(&file, Path::new("/p/b")).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), newer);
    }

    #[test]
    fn a_list_from_an_older_version_number_is_replaced() {
        // Version 0 never existed; it stands for any version this build does not read but a
        // newer build would not have written either.
        let dir = TempDir::new("recent-older");
        let file = dir.path().join("recent.json");
        fs::write(&file, r#"{"version": 0, "projects": ["/p/old"]}"#).unwrap();

        assert_eq!(list(&file), Vec::<String>::new());
        record(&file, Path::new("/p/b")).unwrap();
        assert_eq!(list(&file), ["/p/b"]);
    }

    #[test]
    fn remove_drops_only_the_named_project_and_leaves_newer_files_alone() {
        let dir = TempDir::new("recent-remove");
        let file = dir.path().join("recent.json");
        record(&file, Path::new("/p/a")).unwrap();
        record(&file, Path::new("/p/b")).unwrap();
        record(&file, Path::new("/p/c")).unwrap();

        remove(&file, "/p/b").unwrap();
        assert_eq!(list(&file), ["/p/c", "/p/a"]);

        // Removing a path not in the list is a no-op.
        remove(&file, "/p/missing").unwrap();
        assert_eq!(list(&file), ["/p/c", "/p/a"]);

        let newer = r#"{"version": 2, "projects": ["/p/a"]}"#;
        fs::write(&file, newer).unwrap();
        remove(&file, "/p/a").unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), newer);
    }

    #[test]
    fn the_file_is_pretty_json_ending_in_a_newline_byte_for_byte() {
        let dir = TempDir::new("recent-bytes");
        let file = dir.path().join("recent.json");
        record(&file, Path::new("/p/a")).unwrap();
        record(&file, Path::new("/p/b")).unwrap();

        let expected =
            "{\n  \"version\": 1,\n  \"projects\": [\n    \"/p/b\",\n    \"/p/a\"\n  ]\n}\n";
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
    }
}
