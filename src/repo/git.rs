//! Low-level `git` subprocess helpers, bounded line readers, and porcelain parsers.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use super::SearchMatch;
use crate::child;
use crate::error::{Error, Result};
use crate::sandbox::GitFence;

/// Where a `git` runs: in the folder `dir`, and inside `fence` when that is an untrusted
/// worktree.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place<'a> {
    pub(super) dir: &'a Path,
    pub(super) fence: Option<&'a GitFence>,
}

impl<'a, P: AsRef<Path> + ?Sized> From<&'a P> for Place<'a> {
    fn from(dir: &'a P) -> Self {
        Self {
            dir: dir.as_ref(),
            fence: None,
        }
    }
}

/// Runs `git` in `place` and returns what it printed.
pub(super) fn git<'a>(place: impl Into<Place<'a>>, args: &[&str]) -> Result<String> {
    run_git(place, None, args)
}

/// `args` with git's hooks turned off, for a command on an index or a worktree of Postil's own,
/// where no hook of the engineer's is meant to run.
pub(super) fn without_hooks<'a>(args: &[&'a str]) -> Vec<&'a str> {
    [&["-c", "core.hooksPath=/dev/null"], args].concat()
}

/// What `here` and `beside` give, run at once: `beside` on a thread of its own, so two `git`
/// calls take as long as the slower one.
pub(super) fn both<A, B: Send>(
    here: impl FnOnce() -> A,
    beside: impl FnOnce() -> B + Send,
) -> (A, B) {
    std::thread::scope(|scope| {
        let beside = scope.spawn(beside);
        let here = here();

        (here, beside.join().expect("a git worker does not panic"))
    })
}

/// `bytes` as text, those that are not UTF-8 shown as replacement characters.
pub(super) fn lossy_text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

/// Runs a single `git rev-parse --show-toplevel --absolute-git-dir` in `dir`, falling back to
/// two separate calls only when either path holds an embedded newline.
pub(super) fn rev_parse_root_and_git_dir(dir: &Path) -> Result<(PathBuf, PathBuf)> {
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
pub(super) fn rev_parse_path(dir: &Path, search: Search, option: &str) -> Result<PathBuf> {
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

/// Runs `git` in `place`, with `index` as its index file when given, and returns what it
/// printed.
pub(super) fn run_git<'a>(
    place: impl Into<Place<'a>>,
    index: Option<&Path>,
    args: &[&str],
) -> Result<String> {
    // A file name that is not UTF-8 is shown with replacement characters and then fails to
    // open. Accepted: the page and its JSON are UTF-8, so such a name cannot round-trip.
    run_git_bytes(place, index, args).map(lossy_text)
}

/// [`run_git`], returning the bytes git printed.
pub(super) fn run_git_bytes<'a>(
    place: impl Into<Place<'a>>,
    index: Option<&Path>,
    args: &[&str],
) -> Result<Vec<u8>> {
    let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    run_git_with(place, Search::Here, index, &args, None)
}

/// Reads up to `MAX_GREP_LINE_BYTES` into `line` up to `\n`, discarding any remaining bytes on
/// an oversized line without extra heap allocations.
pub(super) fn read_bounded_line(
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

/// The most characters of a matched line that are kept.
const MATCH_TEXT: usize = 300;

/// One line of `git grep -z -n --column` output, `path\0line\0column\0text\n`, as a
/// [`SearchMatch`] with its text cut to [`MATCH_TEXT`] characters around the match. The path is
/// git's verbatim (`-z`), so a name with a colon or a character git would otherwise quote comes
/// through whole.
pub(super) fn parse_grep_line(raw: &[u8]) -> Option<SearchMatch> {
    let raw = raw.strip_suffix(b"\n").unwrap_or(raw);
    let mut fields = raw.splitn(4, |&byte| byte == 0);
    let path = fields.next().filter(|path| !path.is_empty())?;
    let number = |field: Option<&[u8]>| std::str::from_utf8(field?).ok()?.parse::<u64>().ok();
    let line = number(fields.next())?;
    let column = number(fields.next())?;
    let text = fields.next()?;
    let before = text.get(..usize::try_from(column).ok()?.saturating_sub(1));
    let before = String::from_utf8_lossy(before.unwrap_or_default())
        .chars()
        .count();
    // A match far into a long line would be cut off: the text then starts shortly before it.
    let skipped = if before > MATCH_TEXT / 2 {
        before - MATCH_TEXT / 4
    } else {
        0
    };

    Some(SearchMatch {
        path: String::from_utf8_lossy(path).into_owned(),
        line,
        column,
        text: String::from_utf8_lossy(text)
            .chars()
            .skip(skipped)
            .take(MATCH_TEXT)
            .collect(),
    })
}

/// Where git looks for the repository of the folder it runs in.
#[derive(Debug)]
pub(super) enum Search {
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
pub(super) struct RemovedOnDrop(pub(super) PathBuf);

impl Drop for RemovedOnDrop {
    fn drop(&mut self) {
        drop(fs::remove_file(&self.0));
    }
}

/// Runs `git` in `place` with arguments that may be paths, writes `input` to its standard input
/// when given, and returns what it printed. Without `input` its standard input is empty, so
/// a command that reads a credential from it fails instead of waiting; with
/// `GIT_TERMINAL_PROMPT=0` neither does git ask on the terminal. ssh can still read a key's
/// passphrase from the terminal Postil was started from, which the app from the Dock lacks.
pub(super) fn run_git_with<'a>(
    place: impl Into<Place<'a>>,
    search: Search,
    index: Option<&Path>,
    args: &[&OsStr],
    input: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let mut command = git_command(place, search);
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
pub(super) fn status_entries(status: &str) -> Vec<(&str, &str, Option<&str>)> {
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
/// untracked, `U` unmerged with a file in the working tree (a conflict to resolve), else `D`,
/// `A` or `R` when either column says deleted, added or renamed, in that order, else `M`.
pub(super) fn status_code(xy: &str) -> &'static str {
    if xy == "??" {
        "?"
    } else if xy.contains('U') || xy == "AA" {
        "U"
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
/// ([`run_git_with`]), with no arguments yet. In a fenced place it runs inside the fence.
pub(super) fn git_command<'a>(place: impl Into<Place<'a>>, search: Search) -> Command {
    let Place { dir, fence } = place.into();
    let mut command = fence.map_or_else(|| Command::new("git"), |fence| fence.command("git"));
    if fence.is_some() {
        // Git would record how conflicts were resolved in the shared `rr-cache`, which the fence
        // keeps shut, and then fail a commit it has made.
        command.args(["-c", "rerere.enabled=false"]);
    }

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
        // Never spawn a repository-configured fsmonitor daemon from Postil's own git calls
        // (an untrusted worktree must not execute arbitrary commands during status/add/diff).
        .args(["-c", "core.fsmonitor="])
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

/// Time limit and output caps for synchronous `git` calls ([`output_of`]).
const GIT_LIMITS: child::Limits = child::Limits {
    timeout: Duration::from_secs(120),
    stdout: child::Keep::Head(128 << 20),
    stderr: Some(child::Keep::Tail(64 << 10)),
    end_group: false,
};

/// Runs `command`, a [`git_command`] given its `args`, writing `input` to its standard input
/// when given (empty otherwise), and returns what it printed.
pub(super) fn output_of(
    command: Command,
    args: &[&OsStr],
    input: Option<&[u8]>,
) -> Result<Vec<u8>> {
    output_within(command, args, input, GIT_LIMITS.timeout)
}

/// As [`output_of`], for at most `timeout`.
pub(super) fn output_within(
    mut command: Command,
    args: &[&OsStr],
    input: Option<&[u8]>,
    timeout: Duration,
) -> Result<Vec<u8>> {
    let limits = child::Limits {
        timeout,
        ..GIT_LIMITS
    };
    let outcome = child::run(&mut command, input, &limits, None);
    let label = || {
        args.iter()
            .map(|arg| arg.to_string_lossy())
            .collect::<Vec<_>>()
            .join(" ")
    };

    match outcome {
        child::Outcome::NotStarted(err) => Err(Error::SpawnGit(err)),
        child::Outcome::TimedOut => Err(Error::Git {
            command: label(),
            stderr: format!("timed out after {}s", timeout.as_secs()),
        }),
        child::Outcome::Exited(exit) => {
            if !exit.status.is_some_and(|s| s.success()) {
                return Err(Error::Git {
                    command: label(),
                    stderr: String::from_utf8_lossy(&exit.stderr).into_owned(),
                });
            }
            if exit.cut {
                return Err(Error::Git {
                    command: label(),
                    stderr: "output exceeded 128 MiB limit".to_owned(),
                });
            }
            Ok(exit.stdout)
        }
    }
}
