//! Reading and writing the app's own files: the notes, the recent projects, the settings, the
//! layout and the open folders.
//!
//! Each is a JSON object with a `version` field, written as pretty JSON ending in a newline by
//! [`save_json`]. [`parse_versioned`] reads one at the version this build writes, and tells
//! a file of another version apart before its other fields fail the parse. The recent
//! projects, the layout and the open folders are the app's own conveniences and read through
//! [`load_versioned`], which never fails, and keeps a copy of a file it cannot parse before
//! the next save replaces it; the settings and the notes are the engineer's and say why a
//! file cannot be used.
//! The review file is changed under [`lock`], on a lock file beside it, from its read to its
//! write, so two windows cannot drop each other's changes.

use std::ffi::OsString;
use std::fs::{self, File, TryLockError};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// What a versioned file holds, as far as this build can tell ([`load_versioned`]).
#[derive(Debug)]
pub(crate) enum Stored<T> {
    /// A file of the version this build writes.
    Current(T),
    /// A file a newer build wrote: not read, and not to be replaced.
    Newer,
    /// No file, or one that cannot be read or parsed, or of an older version: the next save
    /// replaces it. One that was read but cannot be parsed is first copied beside it
    /// ([`unreadable_copy`]), so what it held is not lost to that save.
    Nothing,
}

/// Where [`load_versioned`] keeps a copy of `file` it could read but not parse:
/// `<file>.unreadable`, beside it. One copy, the latest.
pub(crate) fn unreadable_copy(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".unreadable");
    PathBuf::from(name)
}

/// Copies `bytes`, a file's contents that could not be parsed or came from an older version, to
/// [`unreadable_copy`] and returns nothing: the copy is best effort, and its failure changes
/// nothing for the caller. A copy that already holds these bytes is not written again, so a
/// broken file read on every request costs one comparison.
pub(crate) fn keep_unreadable(file: &Path, bytes: &[u8]) {
    let copy = unreadable_copy(file);
    if fs::read(&copy).is_ok_and(|kept| kept == bytes) {
        return;
    }
    drop(write_atomically(&copy, bytes));
}

/// Why [`parse_versioned`] did not read a file.
#[derive(Debug)]
pub(crate) enum Versioned {
    /// The file is of this other version, older or newer: what the caller makes of that is
    /// its policy ([`other_version`] words a refusal).
    Other(u32),
    /// The file has no `version` to go by, or has this build's and is not of its shape.
    Parse(serde_json::Error),
}

/// Reads `json` as a `T` when its `version` is `version`, the one this build writes: the one
/// check every reader of a versioned file makes, so a `T` it returns is of that version and
/// no reader checks the field again.
///
/// # Errors
///
/// [`Versioned::Other`] for a file of another version, told apart before its other fields
/// fail the parse; [`Versioned::Parse`] for one with no `version` ([`version_of`]), or that
/// is not a `T`.
pub(crate) fn parse_versioned<T: DeserializeOwned>(
    json: &[u8],
    version: u32,
) -> std::result::Result<T, Versioned> {
    // Files written by `save_json` always put `"version": <u32>` as the first key. Peeking it
    // directly lets the matching-version fast path deserialize the file in a single pass instead
    // of parsing the entire JSON twice.
    if peek_leading_version(json) != Some(version) {
        let stored = version_of(json).map_err(Versioned::Parse)?;
        if stored != version {
            return Err(Versioned::Other(stored));
        }
    }
    serde_json::from_slice(json).map_err(Versioned::Parse)
}

/// What a reader that refuses a file of version `stored` says of it, after naming the file:
/// the one wording for it, with the way to read it. `reads` is the newest version this build
/// reads.
pub(crate) fn other_version(stored: u32, reads: u32) -> String {
    let way = if stored > reads {
        "update Postil to read it"
    } else {
        "a Postil from before this one can read it"
    };

    format!("version {stored}, and this build of Postil reads version {reads}: {way}")
}

/// Copies the file at `file` beside it, before it is replaced for good, as `<file>.<why>`, or
/// `<file>.<why>-2` and on when a copy with other contents has that name: no copy is ever
/// replaced. It takes the file's permissions, so a private file's copy is private. Nothing with
/// no file, or with a copy that holds the same already.
///
/// # Errors
///
/// When `file` cannot be read, or the copy cannot be written: what is there is then not to be
/// replaced.
pub(crate) fn keep_copy(file: &Path, why: &str) -> io::Result<()> {
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    // Written whole under a name of its own first: a part of a copy would pass for one.
    let permissions = fs::metadata(file)?.permissions();
    let whole = beside(
        file,
        &format!(
            ".{}.{}.tmp",
            std::process::id(),
            WRITES.fetch_add(1, Ordering::Relaxed)
        ),
    );
    let kept = File::options()
        .write(true)
        .create_new(true)
        .mode(permissions.mode() & 0o7777)
        .open(&whole)
        .and_then(|mut out| {
            out.write_all(&bytes)?;
            out.sync_all()
        })
        .and_then(|()| name_copy(file, why, &whole, &bytes));
    drop(fs::remove_file(&whole));

    kept
}

/// Gives the copy at `whole`, which holds `bytes`, the first name free of those [`keep_copy`]
/// takes, or none when a copy of the same is there.
fn name_copy(file: &Path, why: &str, whole: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut number = 1_u32;
    loop {
        let copy = if number == 1 {
            beside(file, &format!(".{why}"))
        } else {
            beside(file, &format!(".{why}-{number}"))
        };
        match fs::hard_link(whole, &copy) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if fs::read(&copy).is_ok_and(|kept| kept == bytes) {
                    return Ok(());
                }

                number += 1;
            }
            // A volume without hard links.
            Err(_) if !copy.exists() => return fs::rename(whole, &copy),
            linked => return linked,
        }
    }
}

/// The path of `file` with `more` after its name.
fn beside(file: &Path, more: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(more);

    PathBuf::from(name)
}

/// Writes `value`, of format version `version`, to `file` as [`save_json`] does. A file there of
/// an older version is first copied beside it ([`keep_copy`]) as `<file>.v<its version>`: an older
/// Postil cannot read what replaces it.
///
/// # Errors
///
/// When a newer Postil wrote the file there, or it cannot be read; and as [`keep_copy`] and
/// [`write_atomically`]. The file is then as it was.
pub(crate) fn save_versioned<T: Serialize>(file: &Path, version: u32, value: &T) -> io::Result<()> {
    match version_at(file)? {
        Some(stored) if stored > version => {
            return Err(io::Error::other(format!(
                "it is {}",
                other_version(stored, version)
            )));
        }
        Some(stored) if stored < version => keep_copy(file, &format!("v{stored}"))?,
        _ => {}
    }

    save_json(file, value)
}

/// The `version` of the file at `file`, of which only the start is read where that tells it;
/// `None` when there is no file, or it says none.
///
/// # Errors
///
/// When the file is there and cannot be read.
fn version_at(file: &Path) -> io::Result<Option<u32>> {
    use std::io::Read as _;

    let mut head = Vec::new();
    match File::open(file) {
        Ok(handle) => handle.take(64).read_to_end(&mut head)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if let Some(version) = peek_leading_version(&head) {
        return Ok(Some(version));
    }

    Ok(version_of(&fs::read(file)?).ok())
}

/// Reads `file` as a `T` when its `version` is `version`, the one this build writes.
pub(crate) fn load_versioned<T: DeserializeOwned>(file: &Path, version: u32) -> Stored<T> {
    load_versioned_migrating(file, version, |_, _| None)
}

/// Reads `file` as a `T`, allowing callers to migrate older schema versions (`stored < version`)
/// into the current shape while continuing to refuse newer versions (`stored > version`) as
/// [`Stored::Newer`]. Unmigratable older files and broken JSON are backed up beside `file` via
/// [`unreadable_copy`] before returning [`Stored::Nothing`].
pub(crate) fn load_versioned_migrating<T, F>(file: &Path, version: u32, migrate: F) -> Stored<T>
where
    T: DeserializeOwned,
    F: FnOnce(u32, serde_json::Value) -> Option<T>,
{
    let Ok(bytes) = fs::read(file) else {
        return Stored::Nothing;
    };
    match parse_versioned(&bytes, version) {
        Ok(stored) => Stored::Current(stored),
        Err(Versioned::Other(stored)) if stored > version => Stored::Newer,
        Err(problem) => {
            if let Versioned::Other(stored) = problem
                && let Ok(raw) = serde_json::from_slice(&bytes)
                && let Some(upgraded) = migrate(stored, raw)
            {
                return Stored::Current(upgraded);
            }

            // The file reads as absent and is replaced on the next save; keep a backup copy
            // beside it so user data is never silently lost.
            keep_unreadable(file, &bytes);

            Stored::Nothing
        }
    }
}

/// Reads a leading `"version": <u32>` from a JSON object in O(1) bytes without scanning the rest
/// of the file. Returns `None` if the file does not start with that key, letting the caller fall
/// back to [`version_of`].
fn peek_leading_version(bytes: &[u8]) -> Option<u32> {
    let mut rest = trim_json_ws(bytes).strip_prefix(b"{")?;
    rest = trim_json_ws(rest).strip_prefix(b"\"version\"")?;
    rest = trim_json_ws(rest).strip_prefix(b":")?;
    rest = trim_json_ws(rest);

    let digit_end = rest
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(rest.len());
    if digit_end == 0 || (digit_end > 1 && rest[0] == b'0') {
        return None;
    }

    let after = trim_json_ws(&rest[digit_end..]);
    if !matches!(after.first(), Some(b',' | b'}')) {
        return None;
    }

    std::str::from_utf8(&rest[..digit_end]).ok()?.parse().ok()
}

fn trim_json_ws(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        .unwrap_or(bytes.len());
    &bytes[start..]
}

/// The `version` field of the JSON object `json`. Every other field is ignored, so this reads
/// a file, or a run log's header line, of any version.
///
/// # Errors
///
/// When `json` is neither an object with a `version` that is a `u32` nor an array whose first
/// element is one (serde's derive accepts both).
fn version_of(json: &[u8]) -> serde_json::Result<u32> {
    // The name shows in serde's message for a value that is not an object ("expected struct
    // VersionOnly"), which the page shows for a broken review file or run log: renaming it
    // changes that message.
    #[derive(Deserialize)]
    struct VersionOnly {
        version: u32,
    }
    serde_json::from_slice::<VersionOnly>(json).map(|stored| stored.version)
}

/// Whether `file` exists and holds a JSON object whose `version` is newer than `version`,
/// peeking the leading bytes first so common versioned files are checked in O(1) I/O.
pub(crate) fn is_newer_version(file: &Path, version: u32) -> bool {
    version_at(file).is_ok_and(|stored| stored.is_some_and(|stored| stored > version))
}

/// Writes `value` to `file` as pretty JSON ending in a newline, through [`write_atomically`].
///
/// # Errors
///
/// As [`write_atomically`].
pub(crate) fn save_json<T: Serialize>(file: &Path, value: &T) -> io::Result<()> {
    write_atomically(file, &pretty_json(value))
}

/// Writes `value` to `file` as pretty JSON ending in a newline using an atomic rename without
/// `fsync`. Suitable for convenience UI-state files (`folders.json`, `layout.json`, `recent.json`)
/// where a running reader must never see a partial write, but power-loss durability is
/// unnecessary: after a power loss the file may be empty, and is then read as missing.
///
/// # Errors
///
/// As [`write_atomically`].
pub(crate) fn save_json_relaxed<T: Serialize>(file: &Path, value: &T) -> io::Result<()> {
    write_atomically_with(file, &pretty_json(value), false)
}

/// `value` as the app's files hold it: pretty JSON ending in a newline.
fn pretty_json<T: Serialize>(value: &T) -> Vec<u8> {
    let mut json = serde_json::to_vec_pretty(value).expect(
        "serde_json fails only on a map key that is not a string or a failing Serialize impl, \
         and the app's files have neither",
    );
    json.push(b'\n');
    json
}

/// Writes `bytes` to a temporary file beside `file`, syncs it, and renames it over `file`, so
/// a crash leaves the old file or the new one and never a part. Creates the directory first
/// when it does not exist.
///
/// A symbolic link at `file` is followed (through further links, up to [`MAX_LINKS`]) and the
/// file it points at is replaced, so the link stays in place: an engineer who links
/// `settings.json` into a dotfiles repository keeps the link. A link to a missing file
/// creates that file, and its directory when that is missing too. An error through a link
/// names the file it points at, since that is the directory that must be writable. The new
/// file takes the old one's permissions, from its creation, so a `0600` file stays private;
/// a new file gets the default mode (`0666` less the umask). Neither the owner nor the group
/// is copied: the process can only create files it owns, and on macOS a new file takes its
/// directory's group, so the group bits of a `0640` file then apply to that group.
///
/// A failure before the rename leaves the old file. After the rename the directory is synced,
/// so the rename survives a power loss, and so is its parent, so a directory just created
/// survives too; a second new level above that is not synced (accepted: only the recent list
/// lives that deep in a new `~/.config`). A failure to sync is ignored: the new file is in
/// place and readers see it, and reporting a failed write would make the caller redo a write
/// that happened (a note saved twice).
///
/// Every call writes a temporary file of its own, so calls on one file at once, from this
/// process or another, never write into each other's; the last rename wins. A crash between
/// creating the temporary and the rename leaves it behind; readers ignore it.
pub(crate) fn write_atomically(file: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomically_with(file, bytes, true)
}

/// [`write_atomically`], syncing or not.
fn write_atomically_with(file: &Path, bytes: &[u8], sync: bool) -> io::Result<()> {
    let real = follow_links(file);
    let written = replace(&real, bytes, sync);
    if real == file {
        return written;
    }

    written.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", real.display())))
}

/// The number in the next temporary file's name, so every call in this process uses a name of
/// its own. A unique name only: nothing is ordered by it.
static WRITES: AtomicU64 = AtomicU64::new(0);

/// [`write_atomically`] for a `file` that is not a link.
fn replace(file: &Path, bytes: &[u8], sync: bool) -> io::Result<()> {
    let invalid = |problem| io::Error::new(io::ErrorKind::InvalidInput, problem);
    let dir = file
        .parent()
        .ok_or_else(|| invalid("a file to write needs a directory"))?;
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };

    let name = file
        .file_name()
        .ok_or_else(|| invalid("a file to write needs a name"))?;

    let dir_created = dir != Path::new(".") && !dir.exists();
    if dir_created {
        fs::create_dir_all(dir)?;
    }

    let permissions = match fs::metadata(file) {
        Ok(metadata) => Some(metadata.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    // Access is checked when a file is opened, so the temporary is created with the old mode
    // rather than narrowed after: another user cannot open it in between. `0o666` is
    // what `File::create` uses for a new file.
    let mode = permissions
        .as_ref()
        .map_or(0o666, |permissions| permissions.mode() & 0o7777);

    // Creating the temporary claims its name. A leftover of a crashed process that had this
    // pid holds a name already, so the next one is taken: the leftover is never reused with
    // its own mode, and never fails the write.
    let (temporary, mut out) = loop {
        let temporary = dir.join(format!(
            "{}.{}.{}.tmp",
            name.to_string_lossy(),
            std::process::id(),
            WRITES.fetch_add(1, Ordering::Relaxed)
        ));
        let created = File::options()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temporary);
        match created {
            Ok(out) => break (temporary, out),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    };
    let written = (|| {
        // The umask narrowed the mode above; this restores the old file's exact bits.
        if let Some(permissions) = permissions {
            out.set_permissions(permissions)?;
        }

        out.write_all(bytes)?;
        if sync {
            out.sync_all()?;
        }

        fs::rename(&temporary, file)
    })();
    if written.is_err() {
        // Best effort: a leftover temporary file is ignored by every reader.
        drop(fs::remove_file(&temporary));
    }

    written?;

    if sync {
        drop(File::open(dir).and_then(|dir| dir.sync_all()));
        if dir_created && let Some(parent) = dir.parent() {
            drop(File::open(parent).and_then(|parent| parent.sync_all()));
        }
    }

    Ok(())
}

/// The most symbolic links [`write_atomically`] follows from one path: macOS's `MAXSYMLINKS`
/// (`<sys/param.h>`), the count at which the system itself gives up on a path.
const MAX_LINKS: usize = 32;

/// `file` with the symbolic links at its end followed: the file it names, the missing file
/// its last link points at, or `file` itself when it is not a link.
///
/// After [`MAX_LINKS`] links it stops and returns the path it reached, still a link: the
/// system then refuses that path with ELOOP ("too many levels of symbolic links") at the
/// first use, so a cycle fails with the system's own message instead of looping here.
pub(crate) fn follow_links(file: &Path) -> PathBuf {
    let mut file = file.to_owned();
    for _ in 0..MAX_LINKS {
        // `readlink` fails with EINVAL on a path that is not a link and with ENOENT on a
        // missing one: this is the file to write. Any other failure (no permission to search
        // a directory on the way) comes back from the write itself, naming the same path.
        let Ok(target) = fs::read_link(&file) else {
            return file;
        };
        // A relative target is relative to the link's directory; `join` keeps an absolute one
        // as it is.
        let dir = file
            .parent()
            .expect("a path that is a link has a parent, the empty path for a bare name");
        file = dir.join(target);
    }
    file
}

/// How long [`lock`] waits for another process to release a lock. A writer holds one while it
/// reads, changes and writes its file, milliseconds; arbitrary, far above that and short
/// enough that a stuck process shows as an error rather than as page requests that never
/// answer.
pub(crate) const LOCK_WAIT: Duration = Duration::from_secs(2);

/// Initial and maximum retry backoff while [`lock`] waits for another writer to release a lock.
/// Lock holds are typically 1-2 ms, so starting at 1 ms avoids a fixed 20 ms stall on contention
/// while capping at 20 ms keeps waiting CPU-light.
const LOCK_RETRY_MIN: Duration = Duration::from_millis(1);
const LOCK_RETRY_MAX: Duration = Duration::from_millis(20);

/// Takes the exclusive lock on the file at `path`, creating it and its directory when they
/// are missing, and waiting up to [`LOCK_WAIT`] for another window or process to release it.
/// The lock is released when the returned file is dropped. Blocks the calling thread while it
/// waits.
///
/// Run and thread locks do not use it (`run/log.rs`, `take_lock`): a window that runs an
/// agent holds them for the whole run, so a send waits only out a forked child's copy (fork
/// to exec), 200 ms at most, and then reports the other run.
///
/// # Errors
///
/// [`TryLockError::WouldBlock`] when the lock is still held after [`LOCK_WAIT`];
/// [`TryLockError::Error`] when the file cannot be created, opened or locked.
pub(crate) fn lock(path: &Path) -> std::result::Result<File, TryLockError> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        fs::create_dir_all(dir).map_err(TryLockError::Error)?;
    }

    let file = File::options()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)
        .map_err(TryLockError::Error)?;

    let deadline = Instant::now() + LOCK_WAIT;
    let mut delay = LOCK_RETRY_MIN;

    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(delay);
                delay = (delay * 2).min(LOCK_RETRY_MAX);
            }
            Err(error) => return Err(error),
        }
    }
}

/// The app's configuration directory: `$XDG_CONFIG_HOME/postil` when that variable holds an
/// absolute path, else `~/.config/postil`, which holds `recent.json`, `settings.json` and
/// `layout.json`.
///
/// # Errors
///
/// [`Error::NoHome`] when neither variable gives a directory.
pub(crate) fn config_dir() -> Result<PathBuf> {
    config_dir_from(
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
    )
}

/// Moves `file` to the Trash, as Finder's Move to Trash does (`NSFileManager`'s
/// `trashItemAtURL`), and returns where it went, so the engineer can put it back. Not Postil's
/// own `trash/` folder (`thread.rs`), which is deleted.
///
/// # Errors
///
/// When `file` cannot be made a file URL, and Foundation's error (no such file, no Trash on
/// its volume, no permission).
#[cfg(target_os = "macos")]
pub(crate) fn move_to_trash(file: &Path) -> io::Result<PathBuf> {
    use objc2_foundation::{NSFileManager, NSURL};

    let url = NSURL::from_file_path(file)
        .ok_or_else(|| io::Error::other(format!("{} cannot be made a file URL", file.display())))?;
    let mut moved = None;
    NSFileManager::defaultManager()
        .trashItemAtURL_resultingItemURL_error(&url, Some(&mut moved))
        .map_err(|error| io::Error::other(error.localizedDescription().to_string()))?;

    let path = moved.and_then(|moved| moved.path()).ok_or_else(|| {
        io::Error::other(format!(
            "{} went to the Trash, which named no place",
            file.display()
        ))
    })?;

    Ok(PathBuf::from(path.to_string()))
}

/// Off macOS there is no Trash to move to.
#[cfg(not(target_os = "macos"))]
pub(crate) fn move_to_trash(_file: &Path) -> io::Result<PathBuf> {
    Err(io::Error::from(io::ErrorKind::Unsupported))
}

/// `config_dir` from the two variables' values, so tests need not change the environment.
fn config_dir_from(xdg_config_home: Option<OsString>, home: Option<OsString>) -> Result<PathBuf> {
    if let Some(config) = xdg_config_home.map(PathBuf::from)
        && config.is_absolute()
    {
        return Ok(config.join("postil"));
    }
    let home = home.filter(|home| !home.is_empty()).ok_or(Error::NoHome)?;
    Ok(PathBuf::from(home).join(".config").join("postil"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, skip_as_root};
    use std::os::unix::fs::MetadataExt as _;

    /// Each copy stays: another with the same name has a number, and the same is kept once.
    #[test]
    fn a_copy_kept_replaces_no_other_and_is_as_private_as_its_file() {
        let dir = crate::testing::TempDir::new("files-keep-copy");
        let file = dir.path().join("a.json");
        let copy = |name: &str| fs::read_to_string(dir.path().join(name)).ok();
        keep_copy(&file, "v1").unwrap();
        assert_eq!(copy("a.json.v1"), None, "no file, no copy");

        for text in ["one", "one", "two", "one"] {
            fs::write(&file, text).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
            keep_copy(&file, "v1").unwrap();
        }
        assert_eq!(copy("a.json.v1").as_deref(), Some("one"));
        assert_eq!(copy("a.json.v1-2").as_deref(), Some("two"));
        assert_eq!(copy("a.json.v1-3"), None);
        let left = fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(left, 3, "the file and its two copies");
        let mode = fs::metadata(dir.path().join("a.json.v1")).unwrap().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    /// Only a file of an older version is copied, whatever the order of its keys; one whose copy
    /// cannot be made is not replaced.
    #[test]
    fn a_save_over_an_older_version_keeps_it_or_writes_nothing() {
        let dir = crate::testing::TempDir::new("files-save-versioned");
        let file = dir.path().join("a.json");
        let names = || fs::read_dir(dir.path()).unwrap().count();
        let new = serde_json::json!({ "version": 3 });
        for same_or_none in [None, Some(r#"{"version": 3}"#), Some("not json")] {
            if let Some(text) = same_or_none {
                fs::write(&file, text).unwrap();
            }
            save_versioned(&file, 3, &new).unwrap();
            assert_eq!(names(), 1, "{same_or_none:?}");
        }

        let older = r#"{"notes": [], "version": 2}"#;
        fs::write(&file, older).unwrap();
        save_versioned(&file, 3, &new).unwrap();
        let kept = fs::read_to_string(dir.path().join("a.json.v2")).unwrap();
        assert_eq!(kept, older);

        let newer = r#"{"version": 4}"#;
        fs::write(&file, newer).unwrap();
        let refused = save_versioned(&file, 3, &new).unwrap_err().to_string();
        assert!(refused.contains("version 4"), "{refused}");
        assert_eq!(fs::read_to_string(&file).unwrap(), newer);

        if crate::testing::skip_as_root() {
            return;
        }

        let locked = r#"{"version": 1}"#;
        fs::write(&file, locked).unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let saved = save_versioned(&file, 3, &new);
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(saved.is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), locked);

        // One that cannot be read may hold anything.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(save_versioned(&file, 3, &new).is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), locked);
    }

    #[test]
    fn config_dir_prefers_an_absolute_xdg_config_home_and_falls_back_to_home() {
        let dir = |xdg: Option<&str>, home: Option<&str>| {
            config_dir_from(xdg.map(OsString::from), home.map(OsString::from))
                .map_err(|error| error.to_string())
        };
        assert_eq!(dir(Some("/x"), Some("/h")), Ok(PathBuf::from("/x/postil")));
        assert_eq!(
            dir(Some("relative"), Some("/h")),
            Ok(PathBuf::from("/h/.config/postil")),
            "a relative XDG_CONFIG_HOME is ignored, as the XDG spec says"
        );
        assert_eq!(
            dir(None, Some("/h")),
            Ok(PathBuf::from("/h/.config/postil"))
        );
        for home in [None, Some("")] {
            let expected = Err("cannot find the home directory (is HOME set?)".to_owned());
            assert_eq!(dir(None, home), expected);
        }
    }

    /// A file written again keeps its mode, and only its permission bits.
    #[test]
    fn a_file_keeps_its_mode() {
        let dir = TempDir::new("files-mode");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        let kept = dir.path().join("kept.json");
        fs::write(&kept, "old").unwrap();
        fs::set_permissions(&kept, fs::Permissions::from_mode(0o640)).unwrap();
        write_atomically(&kept, b"new").unwrap();
        assert_eq!(mode(&kept), 0o640);
    }

    #[test]
    fn a_path_without_a_file_name_is_refused_before_anything_is_written() {
        let error = write_atomically(Path::new("/"), b"x").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn a_link_to_a_missing_file_creates_that_file_and_stays_a_link() {
        let dir = TempDir::new("files-dangling");
        let link = dir.path().join("settings.json");
        std::os::unix::fs::symlink("real.json", &link).unwrap();

        write_atomically(&link, b"new").unwrap();

        assert_eq!(fs::read_link(&link).unwrap(), Path::new("real.json"));
        assert_eq!(fs::read(dir.path().join("real.json")).unwrap(), b"new");
    }

    #[test]
    fn a_write_through_a_link_replaces_the_file_it_points_at_and_keeps_the_link() {
        let dir = TempDir::new("files-link");
        let target = dir.path().join("real.json");
        fs::write(&target, "old").unwrap();
        let link = dir.path().join("settings.json");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        write_atomically(&link, b"new").unwrap();

        assert_eq!(fs::read_link(&link).unwrap(), target);
        assert_eq!(fs::read(&target).unwrap(), b"new");
    }

    #[test]
    fn a_rename_that_fails_leaves_no_temporary_file() {
        let dir = TempDir::new("files-blocked-rename");
        let blocked = dir.path().join("blocked");
        fs::create_dir_all(blocked.join("inside")).unwrap();

        assert!(write_atomically(&blocked, b"new").is_err());
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            1,
            "only the folder"
        );
    }

    #[test]
    fn a_failed_write_through_a_link_names_the_file_it_points_at() {
        if skip_as_root() {
            return;
        }

        let dir = TempDir::new("files-blocked-target");
        let target_dir = dir.path().join("dotfiles");
        fs::create_dir(&target_dir).unwrap();

        let link = dir.path().join("settings.json");
        std::os::unix::fs::symlink("dotfiles/settings.json", &link).unwrap();
        fs::set_permissions(&target_dir, fs::Permissions::from_mode(0o555)).unwrap();

        let error = write_atomically(&link, b"new").unwrap_err();

        fs::set_permissions(&target_dir, fs::Permissions::from_mode(0o755)).unwrap();

        let real = target_dir.join("settings.json");
        assert!(
            error
                .to_string()
                .starts_with(&format!("{}: ", real.display())),
            "{error}"
        );
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn a_cycle_of_links_is_refused_and_nothing_is_written() {
        let dir = TempDir::new("files-cycle");
        std::os::unix::fs::symlink("b", dir.path().join("a")).unwrap();
        std::os::unix::fs::symlink("a", dir.path().join("b")).unwrap();

        let error = write_atomically(&dir.path().join("a"), b"x").unwrap_err();

        assert!(error.to_string().contains("symbolic links"), "{error}");
        assert_eq!(
            fs::read_dir(dir.path()).unwrap().count(),
            2,
            "only the two links"
        );
    }

    #[test]
    fn leftover_temporaries_with_this_pid_do_not_fail_the_write() {
        let dir = TempDir::new("files-leftover");
        let file = dir.path().join("settings.json");

        // Leftovers of a crashed process that had this pid, under the next names this process
        // would use. Tests run in parallel and also take numbers, so a stretch ahead is taken.
        let next = WRITES.load(Ordering::Relaxed);
        for number in next..next + 64 {
            let name = format!("settings.json.{}.{number}.tmp", std::process::id());
            fs::write(dir.path().join(name), b"stale").unwrap();
        }

        write_atomically(&file, b"new").unwrap();

        assert_eq!(fs::read(&file).unwrap(), b"new");
    }

    /// A versioned file of the shape [`load_versioned`] is given in the app.
    #[derive(Debug, PartialEq, Eq, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Probe {
        version: u32,
        value: u32,
    }

    /// What `load_versioned` makes of `contents` (`None`: no file), for a build at version 2.
    fn loaded(name: &str, contents: Option<&str>) -> Stored<Probe> {
        let dir = TempDir::new(&format!("files-{name}"));
        let file = dir.path().join("probe.json");
        if let Some(contents) = contents {
            fs::write(&file, contents).unwrap();
        }

        load_versioned(&file, 2)
    }

    #[test]
    fn a_file_of_this_version_is_read_and_a_newer_one_is_newer_whatever_its_fields() {
        assert!(matches!(
            loaded("current", Some(r#"{"version": 2, "value": 7}"#)),
            Stored::Current(Probe {
                version: 2,
                value: 7
            })
        ));
        for newer in [
            r#"{"version": 3, "value": 7}"#,
            r#"{"version": 3, "renamed": [1, 2]}"#,
        ] {
            assert!(
                matches!(loaded("newer", Some(newer)), Stored::Newer),
                "{newer}"
            );
        }
    }

    #[test]
    fn a_missing_unreadable_broken_or_older_file_is_nothing() {
        for (name, contents) in [
            ("missing", None),
            ("broken", Some("{ not json")),
            ("no-version", Some(r#"{"value": 7}"#)),
            ("older", Some(r#"{"version": 1, "value": 7}"#)),
            (
                "unknown-field",
                Some(r#"{"version": 2, "value": 7, "x": 1}"#),
            ),
        ] {
            assert!(matches!(loaded(name, contents), Stored::Nothing), "{name}");
        }

        // What was read but not parsed (or came from an older version) is kept beside the file.
        let dir = TempDir::new("files-kept");
        let file = dir.path().join("probe.json");
        for (contents, kept) in [
            ("{ not json", true),
            (r#"{"version": 2, "value": 7, "x": 1}"#, true),
            (r#"{"version": 1, "value": 7}"#, true),
        ] {
            drop(fs::remove_file(unreadable_copy(&file)));
            fs::write(&file, contents).unwrap();
            assert!(matches!(load_versioned::<Probe>(&file, 2), Stored::Nothing));

            let copy = fs::read_to_string(unreadable_copy(&file)).ok();
            assert_eq!(copy.as_deref(), kept.then_some(contents), "{contents}");
        }

        // The copy is the latest broken contents: a file broken another way replaces it.
        fs::write(&file, "{ broken again").unwrap();
        assert!(matches!(load_versioned::<Probe>(&file, 2), Stored::Nothing));
        assert_eq!(
            fs::read_to_string(unreadable_copy(&file)).unwrap(),
            "{ broken again"
        );

        // A directory where the file should be: it exists, and reading it fails.
        let dir = TempDir::new("files-unreadable");
        let file = dir.path().join("probe.json");
        fs::create_dir(&file).unwrap();
        assert!(matches!(load_versioned::<Probe>(&file, 2), Stored::Nothing));
    }

    #[test]
    fn load_versioned_migrating_upgrades_older_versions_and_refuses_newer_ones() {
        let dir = TempDir::new("files-migrate");
        let file = dir.path().join("probe.json");

        // Older v1 file migrates into v2 without writing an `.unreadable` backup.
        fs::write(&file, r#"{"version": 1, "oldValue": 42}"#).unwrap();

        let migrated = load_versioned_migrating(&file, 2, |ver, raw| {
            if ver != 1 {
                return None;
            }
            #[expect(
                clippy::cast_possible_truncation,
                reason = "test fixture holds small integer 42"
            )]
            let value = raw.get("oldValue")?.as_u64()? as u32;
            Some(Probe { version: 2, value })
        });
        assert!(matches!(
            migrated,
            Stored::Current(Probe {
                version: 2,
                value: 42
            })
        ));
        assert!(
            !unreadable_copy(&file).exists(),
            "a successful migration must not leave an unreadable backup"
        );

        // Newer v3 file is still refused as `Stored::Newer` and never passed to `migrate`.
        fs::write(&file, r#"{"version": 3, "value": 99}"#).unwrap();

        let newer = load_versioned_migrating::<Probe, _>(&file, 2, |_, _| {
            panic!("migrate must never run on newer versions");
        });
        assert!(matches!(newer, Stored::Newer));
    }
}
