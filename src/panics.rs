//! What a panic leaves: a line in a log, and the rest of Postil running.
//!
//! A release build unwinds, so a panic ends the thread it is on and no other. Each thread that
//! others wait for catches it ([`catch`]) and does what its failing would do: the request gets an
//! error, the run fails and says why, the pool keeps its worker. A panic on the main thread still
//! ends the app, as the window toolkit starts it again there.

use std::any::Any;
use std::fs;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind};
use std::path::Path;
use std::thread;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::files;
use crate::redact;

/// The log's file name, in the configuration folder.
const FILE_NAME: &str = "panics.log";

/// The most the log holds. Past it, the older half goes.
const MAX_LOG: usize = 64 * 1024;

/// The most of a message that is looked through for secrets, and the most of it that is kept. More
/// is read than kept, so that a secret cut in two by the end is masked first.
const MAX_READ: usize = 16 * 1024;
const MAX_KEPT: usize = 2 * 1024;

/// The thread that writes an entry.
const WRITER: &str = "panic-log";

/// Writes each later panic of the process to `panics.log` in the configuration folder, beside
/// what is printed to standard error as before: when it was, the version, the thread, the place in
/// the code and the message, its secrets masked. Called once, before any thread starts. Without a
/// home folder there is no such log.
pub fn log_panics() {
    let Ok(dir) = files::config_dir() else {
        return;
    };

    let file = dir.join(FILE_NAME);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        before(info);
        log(&file, info);
    }));
}

/// Runs `run`, and returns what to tell the engineer when it panicked.
///
/// What `run` was changing may be half changed: the caller sets it right, or drops it.
///
/// # Errors
///
/// A sentence with the panic's message, its secrets masked.
pub(crate) fn catch<T>(run: impl FnOnce() -> T) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(run)).map_err(|panic| {
        // Masking may be what panicked.
        let message = catch_unwind(AssertUnwindSafe(|| kept(said(&*panic))));
        let message = message.unwrap_or_default();

        format!(
            "Postil hit an error of its own ({message}); {FILE_NAME} beside its settings has it"
        )
    })
}

/// The text that has [`panic_if_asked`] panic.
#[cfg(test)]
pub(crate) const PANIC_HERE: &str = "[a test's panic]";

/// Panics when `text`, which a test wrote, holds [`PANIC_HERE`].
#[cfg(test)]
pub(crate) fn panic_if_asked(text: &str) {
    assert!(!text.contains(PANIC_HERE), "a test's panic");
}

/// The message `panic` was started with.
fn said(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("no message")
}

/// `message` as it may be shown and stored: its secrets masked, and its end cut.
fn kept(message: &str) -> String {
    let read = &message[..message.floor_char_boundary(MAX_READ)];
    let mut masked = redact::tokens(read);
    masked.truncate(masked.floor_char_boundary(MAX_KEPT));

    masked
}

/// Adds the panic `info` tells of to `file`.
///
/// A panic in a panic hook ends the process, so the message is masked and written on a thread of
/// its own, whose panic, should there be one, comes back here as an error; the entry is then
/// written without the message.
fn log(file: &Path, info: &PanicHookInfo<'_>) {
    let current = thread::current();
    let name = current.name().unwrap_or("no name");
    if name == WRITER {
        return;
    }

    let place = info.location().map(ToString::to_string);
    let place = place.unwrap_or_else(|| "an unknown place".to_owned());
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let head = format!(
        "{} postil {} thread '{name}' at {place}",
        utc(now.map_or(0, |since| since.as_secs())),
        env!("CARGO_PKG_VERSION"),
    );

    let message = info.payload_as_str().unwrap_or("no message");
    let message = message[..message.floor_char_boundary(MAX_READ)].to_owned();
    let written = thread::Builder::new().name(WRITER.to_owned()).spawn({
        let (file, head) = (file.to_owned(), head.clone());
        move || {
            // Each line of a message is set off, so a line at the margin starts an entry.
            let message = kept(&message).replace('\n', "\n    ");
            append(&file, &format!("{head}\n    {message}\n"))
        }
    });
    let masked = written.is_ok_and(|writer| writer.join().is_ok());
    if !masked {
        drop(append(file, &format!("{head}\n    (no message kept)\n")));
    }
}

/// Adds `entry` at the end of `file`, made with its folder when missing and readable by its owner
/// only, and drops the older half of a log grown past [`MAX_LOG`].
fn append(file: &Path, entry: &str) -> io::Result<()> {
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }

    let mut log = fs::File::options()
        .create(true)
        .read(true)
        .append(true)
        .mode(0o600)
        .open(file)?;
    // Another thread, or another Postil, may write too. Never waited for: this one is panicking.
    let alone = log.try_lock().is_ok();
    log.write_all(entry.as_bytes())?;

    let size = log.metadata()?.len();
    if !alone {
        return Ok(());
    }

    // Let go of by name: a program being started at this moment holds a copy of the open file, and
    // with it the lock, until it runs, and the next entry would find the log held.
    if size <= MAX_LOG as u64 {
        return log.unlock();
    }

    log.seek(SeekFrom::Start(size - (MAX_LOG / 2) as u64))?;
    let mut newer = Vec::with_capacity(MAX_LOG / 2);
    log.read_to_end(&mut newer)?;
    // From the first whole entry on.
    let whole = newer
        .windows(2)
        .position(|pair| pair[0] == b'\n' && pair[1] != b' ');
    log.set_len(0)?;
    log.write_all(whole.map_or(&[], |at| &newer[at + 1..]))?;

    log.unlock()
}

/// `secs` since 1970 as a UTC time (`2026-12-23T10:15:00Z`).
fn utc(secs: u64) -> String {
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Days since 1 March of year 0, so that a leap day ends its year
    // (https://howardhinnant.github.io/date_algorithms.html#civil_from_days).
    let since = days + 719_468;
    let (era, day_of_era) = (since / 146_097, since % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = era * 400 + year_of_era + u64::from(month <= 2);

    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest / 60 % 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn a_time_is_written_as_utc() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_798_020_029), "2026-12-23T10:00:29Z");
    }

    #[test]
    fn a_caught_panic_says_what_it_was_without_its_secrets() {
        assert_eq!(catch(|| 7), Ok(7));

        let told = catch(|| panic!("no such token: ghp_{}", "a1B2".repeat(9))).unwrap_err();
        assert!(told.contains("no such token: ***"), "{told}");
        assert!(!told.contains("a1B2"), "{told}");
    }

    #[test]
    fn the_log_stays_small_and_keeps_its_newest_whole_entries() {
        let dir = TempDir::new("panics-bounded");
        let file = dir.path().join("made/panics.log");
        for number in 0..200 {
            append(
                &file,
                &format!("entry {number}\n    {}\n", "x".repeat(1000)),
            )
            .unwrap();
        }

        let log = fs::read_to_string(&file).unwrap();
        assert!(log.len() <= MAX_LOG, "{}", log.len());
        assert!(log.starts_with("entry "), "{}", &log[..40]);
        assert!(log.contains("entry 199\n"));
    }

    /// The hook is the process's, so it is set in one of its own: this test binary again, running
    /// [`panics_with_the_hook_set`].
    #[test]
    fn a_panic_is_logged_with_its_thread_place_and_version() {
        let dir = TempDir::new("panics-hook");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "panics::tests::panics_with_the_hook_set"])
            .args(["--ignored", "--nocapture"])
            .env("XDG_CONFIG_HOME", dir.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");

        let log = fs::read_to_string(dir.path().join("postil/panics.log")).unwrap();
        let (head, message) = log.split_once('\n').unwrap();
        let version = env!("CARGO_PKG_VERSION");
        assert!(
            head.contains(&format!(
                "Z postil {version} thread 'fails' at src/panics.rs:"
            )),
            "{log}"
        );
        assert_eq!(
            message,
            "    first line, GITHUB_TOKEN=***\n    second line\n"
        );
    }

    #[test]
    #[ignore = "run by a_panic_is_logged_with_its_thread_place_and_version, in a process of its own"]
    fn panics_with_the_hook_set() {
        log_panics();
        let failed = thread::Builder::new()
            .name("fails".to_owned())
            .spawn(|| panic!("first line, GITHUB_TOKEN={}\nsecond line", "s3cretvalue"))
            .unwrap()
            .join();
        failed.unwrap_err();
    }

    /// `panic = "abort"` would end the app at the first panic, whatever catches it, and no test
    /// would see it: the test profile always unwinds.
    #[test]
    fn a_release_build_unwinds() {
        let manifest = include_str!("../Cargo.toml");
        assert!(!manifest.contains("panic = \"abort\""));
    }
}
