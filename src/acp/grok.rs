//! Grok's store of sessions, where the empty second session of a regate is deleted
//! (`Starting::regate_grok` in `connection.rs`).
//!
//! Grok (1.0.116) keeps each session in a folder of its own, grouped by working directory:
//! `$GROK_HOME/sessions/<encoded-cwd>/<session-id>/` (`~/.grok` when `GROK_HOME` is unset),
//! the group named by the URL-encoded directory, or a slug and a hash when that is too long
//! (its own documentation, `user-guide/17-sessions.md`, "Storage Layout"). It offers no
//! `session/delete`. A session that was opened and closed with no prompt holds only the files
//! of [`EMPTY_SESSION_FILES`] (listed by name on 2026-12-20, about 32 KB); a session that ever
//! had a turn has `updates.jsonl`, its conversation log, and more.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The files a session Grok opened and closed with no prompt holds, and the only ones a
/// session may hold to be deleted ([`remove_empty_session`]). Grok's documentation lists
/// `summary.json`, `chat_history.jsonl`, `system_prompt.txt` and `prompt_context.json`; the
/// rest were seen in such sessions on 2026-12-20.
const EMPTY_SESSION_FILES: [&str; 8] = [
    "chat_history.jsonl",
    "chat_history.jsonl.lock",
    "events.jsonl",
    "prompt_context.json",
    "summary.json",
    "summary.json.lock",
    "system_prompt.txt",
    "title_refresh_idx",
];

/// Grok's store of sessions: `$GROK_HOME/sessions`, else `~/.grok/sessions`, as Grok reads
/// them; `None` with neither variable set. Postil starts Grok with its own environment, so
/// Grok reads the same.
pub(super) fn sessions_dir() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let home = set("GROK_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|home| PathBuf::from(home).join(".grok")))?;
    Some(home.join("sessions"))
}

/// Deletes session `id` from Grok's store `sessions` when it is one folder, found by that id
/// alone in one group, that holds nothing but [`EMPTY_SESSION_FILES`], each a plain file. A
/// session with anything else (a turn's log, a folder, a link), an id that names no folder or
/// two, or one that is not a plain name is left alone. Returns whether it was deleted.
///
/// # Errors
///
/// As [`fs::read_dir`] and [`fs::remove_file`]; what was deleted before the error stays
/// deleted, and a folder that gained a file meanwhile stays.
pub(super) fn remove_empty_session(sessions: &Path, id: &str) -> io::Result<bool> {
    let plain = !id.is_empty()
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !plain {
        return Ok(false);
    }

    let mut found = Vec::new();
    for group in fs::read_dir(sessions)? {
        let group = group?;
        if !group.file_type()?.is_dir() {
            continue;
        }
        let folder = group.path().join(id);
        if fs::symlink_metadata(&folder).is_ok_and(|meta| meta.is_dir()) {
            found.push(folder);
        }
    }

    let [folder] = found.as_slice() else {
        return Ok(false);
    };

    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let known = name
            .to_str()
            .is_some_and(|name| EMPTY_SESSION_FILES.contains(&name));
        if !known || !entry.file_type()?.is_file() {
            return Ok(false);
        }
        files.push(entry.path());
    }

    for file in files {
        fs::remove_file(file)?;
    }
    fs::remove_dir(folder)?;

    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    /// A session folder of `files` in group `group` of the store in `dir`.
    fn session(dir: &Path, group: &str, id: &str, files: &[&str]) -> PathBuf {
        let folder = dir.join(group).join(id);
        fs::create_dir_all(&folder).unwrap();
        for file in files {
            fs::write(folder.join(file), "{}").unwrap();
        }

        folder
    }

    /// Only the session named, only while it holds what an empty one does, and only when its
    /// id names one folder: a session with a turn, another group's sessions, an odd id and a
    /// folder in it all stay.
    #[test]
    fn only_the_empty_session_named_is_deleted() {
        let dir = TempDir::new("grok-store");
        let store = dir.path();
        let group = "%2Ftmp%2Frepo";
        let empty = session(store, group, "01a2-empty", &EMPTY_SESSION_FILES);
        let other = session(store, group, "01a2-other", &EMPTY_SESSION_FILES);
        let used = session(
            store,
            group,
            "01a2-used",
            &["summary.json", "updates.jsonl", "chat_history.jsonl"],
        );
        fs::write(store.join("stray-file"), "x").unwrap();

        assert!(!remove_empty_session(store, "01a2-used").unwrap());
        assert!(used.join("updates.jsonl").exists());
        assert!(!remove_empty_session(store, "missing").unwrap());
        for odd in ["", ".", "..", "../01a2-empty", "01a2-empty/summary.json"] {
            assert!(!remove_empty_session(store, odd).unwrap(), "{odd}");
        }

        assert!(remove_empty_session(store, "01a2-empty").unwrap());
        assert!(!empty.exists());
        assert!(other.join("summary.json").exists());

        // A folder inside, or the same id in two groups, is left alone.
        let nested = session(store, group, "01a2-nested", &["summary.json"]);
        fs::create_dir(nested.join("terminal")).unwrap();
        assert!(!remove_empty_session(store, "01a2-nested").unwrap());
        assert!(nested.exists());

        let twice = session(store, group, "01a2-twice", &["summary.json"]);
        session(store, "%2Ftmp%2Fother", "01a2-twice", &["summary.json"]);
        assert!(!remove_empty_session(store, "01a2-twice").unwrap());
        assert!(twice.exists());
    }

    /// A link where a session folder or one of its files would be is not followed.
    #[test]
    fn a_link_in_the_store_is_left_alone() {
        let dir = TempDir::new("grok-store-link");
        let store = dir.path().join("sessions");
        let elsewhere = session(dir.path(), "elsewhere", "01a2-target", &["summary.json"]);
        fs::create_dir_all(store.join("g")).unwrap();
        std::os::unix::fs::symlink(&elsewhere, store.join("g").join("01a2-target")).unwrap();

        assert!(!remove_empty_session(&store, "01a2-target").unwrap());
        assert!(elsewhere.join("summary.json").exists());

        let folder = session(&store, "g", "01a2-linked-file", &["summary.json"]);
        std::os::unix::fs::symlink(
            elsewhere.join("summary.json"),
            folder.join("system_prompt.txt"),
        )
        .unwrap();

        assert!(!remove_empty_session(&store, "01a2-linked-file").unwrap());
        assert!(folder.join("summary.json").exists());
    }
}
