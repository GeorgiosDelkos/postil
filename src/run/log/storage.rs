//! Run log file locking, header parsing, and ACP tool-call output serialization.

use std::collections::HashMap;
use std::fs::{self, File, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use super::{
    ACTIVE_LOCK_PATIENCE, Entry, Header, LOCK_PATIENCE, LOG_VERSION, LOG_VERSION_BEFORE_EFFORT,
    Output, Place, Step, ToolCallContent, ToolCallStatus,
};
use crate::acp::{ContentBlock, Location, SessionUpdate, ToolKind};
use crate::error::{Error, Result};
use crate::files::{Versioned, other_version, parse_versioned};

/// The [`Error::WriteRun`] of a failed write to `path`.
pub(super) fn cannot_write(path: &Path) -> impl FnOnce(io::Error) -> Error {
    |source| Error::WriteRun {
        path: path.to_owned(),
        source,
    }
}

/// The [`Error::ReadRun`] of a failed read of `path`.
pub(in crate::run) fn cannot_read(path: &Path) -> impl FnOnce(io::Error) -> Error {
    |source| Error::ReadRun {
        path: path.to_owned(),
        source,
    }
}

/// Opens the lock file `runs/active.lock` at `path`, making it when missing.
fn open_active(path: &Path) -> io::Result<File> {
    File::options()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
}

/// Opens `runs/active.lock` in the runs directory `dir`, making both when missing, and takes
/// its exclusive lock, held until the returned file is dropped. [`Run::create`] holds it while
/// it takes a run number and its thread's lock, waits for a thread's lock and counts live runs
/// again (up to [`LOCK_PATIENCE`] each), and opens the run, which for an ask saves its note
/// (up to [`crate::files::LOCK_WAIT`] for the notes' lock): it is waited for longer than all
/// of that, so a send in another window at the same moment waits its turn, not fails.
///
/// # Errors
///
/// [`Error::RunElsewhere`] while another window holds it past [`ACTIVE_LOCK_PATIENCE`], and
/// [`Error::WriteRun`] when the file cannot be made or locked.
pub(super) fn hold_run_lock(dir: &Path) -> Result<File> {
    fs::create_dir_all(dir).map_err(cannot_write(dir))?;

    let path = dir.join("active.lock");
    let active = open_active(&path).map_err(cannot_write(&path))?;
    take_lock(&active, &path, ACTIVE_LOCK_PATIENCE)?;

    Ok(active)
}

/// [`hold_run_lock`]'s lock on `runs/active.lock` in the runs directory `dir`, taken only
/// when nothing holds it now, else `None`: for work that a later open can do as well, which
/// must not wait on a run another window is creating. Makes the lock file, never `dir`.
pub(in crate::run) fn try_run_lock(dir: &Path) -> Option<File> {
    let active = open_active(&dir.join("active.lock")).ok()?;
    active.try_lock().ok()?;
    Some(active)
}

/// Opens the lock file of thread `id`, `threads/<id>.lock` beside the runs directory `dir`,
/// making both when missing, and takes its exclusive lock, held until the returned file is
/// dropped. A live run holds it ([`Run::create`]); ending or forgetting the thread holds it so
/// that no run, in any window, works in the worktree meanwhile. This window's own live run in
/// the thread holds it too, through another open file, so it refuses then as well.
///
/// # Errors
///
/// [`Error::BadRequest`] for an id that is not a run's (the record's ids can be edited by
/// hand, and this one names a file); [`Error::RunElsewhere`] while a run holds it; and
/// [`Error::WriteRun`] when the file cannot be made or locked.
pub(in crate::run) fn hold_thread_lock(dir: &Path, id: &str) -> Result<File> {
    if run_number(id).is_none() {
        return Err(Error::BadRequest(format!(
            "thread id {id:?}: expected R and a number"
        )));
    }

    let threads = threads_dir(dir);
    fs::create_dir_all(&threads).map_err(cannot_write(&threads))?;

    let path = threads.join(format!("{id}.lock"));
    let deadline = Instant::now() + LOCK_PATIENCE;

    loop {
        let file = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(cannot_write(&path))?;
        let left = deadline.saturating_duration_since(Instant::now());
        take_lock(&file, &path, left)?;

        // Verify the locked descriptor still matches the inode at `path`: another holder may
        // have unlinked the file via `remove_thread_lock` while we waited for its flock.
        if same_inode(&file, &path) {
            return Ok(file);
        }

        if Instant::now() >= deadline {
            return Err(Error::RunElsewhere);
        }
    }
}

/// True when `file` still refers to the same inode currently linked at `path`.
#[cfg(unix)]
fn same_inode(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;

    let inode = |meta: fs::Metadata| (meta.dev(), meta.ino());
    match (file.metadata(), fs::metadata(path)) {
        (Ok(held), Ok(linked)) => inode(held) == inode(linked),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_inode(_file: &File, path: &Path) -> bool {
    path.exists()
}

/// Deletes thread `id`'s lock file, once no run will work in the thread again: it was
/// forgotten, or never made it into the record. The caller holds its lock, so no window can
/// lock the file being removed. Another window's count that lists the file as it goes reads it
/// as free ([`live_threads`]).
pub(in crate::run) fn remove_thread_lock(dir: &Path, id: &str) {
    if run_number(id).is_some() {
        // A file left behind is an empty file that locks nothing; nothing reads it.
        drop(fs::remove_file(threads_dir(dir).join(format!("{id}.lock"))));
    }
}

/// The ids of the threads whose lock is held now, in any window, this one's included
/// ([`live_threads`]), counted under `runs/active.lock` as every count is. A thread's id is its
/// first run's, so an analysis run, whose thread has no other, is live exactly while its id is
/// here.
///
/// # Errors
///
/// As [`hold_run_lock`] and [`live_threads`].
pub(in crate::run) fn held_threads(dir: &Path) -> Result<Vec<String>> {
    let _active = hold_run_lock(dir)?;
    live_threads(dir, None)
}

/// The ids of the threads whose lock a run holds now, in any window, `except` the one the
/// caller holds; sorted. Each lock is only tried, never waited for, so a lock released a moment
/// ago can read as held ([`Run::create`] counts again). Every count runs under
/// [`hold_run_lock`], so no other count holds a lock for a moment meanwhile. Ending or
/// forgetting a thread holds its lock too, and reads as a live run while it lasts: seconds for
/// an Apply on a large repository.
pub(super) fn live_threads(dir: &Path, except: Option<&str>) -> Result<Vec<String>> {
    let threads = threads_dir(dir);
    let entries = match fs::read_dir(&threads) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(cannot_read(&threads)(error)),
    };

    let mut live = Vec::new();
    for entry in entries {
        let entry = entry.map_err(cannot_read(&threads))?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".lock")) else {
            continue;
        };
        if run_number(id).is_none() || Some(id) == except {
            continue;
        }

        let file = match File::open(entry.path()) {
            Ok(file) => file,
            // Removed since the listing ([`remove_thread_lock`]): no run holds it.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(cannot_read(&entry.path())(error)),
        };
        match file.try_lock() {
            // Dropping the file releases the lock it took.
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => live.push(id.to_owned()),
            Err(TryLockError::Error(error)) => return Err(cannot_read(&entry.path())(error)),
        }
    }

    live.sort_by_key(|id| run_number(id));

    Ok(live)
}

/// `<git dir>/postil/threads`, beside the runs directory `dir`: one lock file per thread.
pub(super) fn threads_dir(dir: &Path) -> PathBuf {
    dir.with_file_name("threads")
}

/// Takes the exclusive lock on `file`, opened at `path`: [`Error::RunElsewhere`] while another
/// holds it, and [`Error::WriteRun`] when it cannot be locked.
///
/// A `flock` lock belongs to the open file, and a process this app forks (git, an agent)
/// holds a copy of every open file from its fork until its exec closes them. A lock released
/// a moment ago can so look held for microseconds, which a send right after a run ends hit in
/// the tests. The lock is therefore tried for up to `patience`; a window that really runs an
/// agent holds a thread's lock far longer.
fn take_lock(file: &File, path: &Path, patience: Duration) -> Result<()> {
    let deadline = Instant::now() + patience;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => return Err(Error::RunElsewhere),
            Err(TryLockError::Error(error)) => return Err(cannot_write(path)(error)),
        }
    }
}

/// The log in `dir` of the run `id` (`R7`).
pub(in crate::run) fn log_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.jsonl"))
}

/// Removes the log in `dir` of the run `id`: false when there was none.
///
/// # Errors
///
/// [`Error::WriteRun`] when it cannot be removed.
pub(in crate::run) fn remove_log(dir: &Path, id: &str) -> Result<bool> {
    let file = log_file(dir, id);
    match fs::remove_file(&file) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(cannot_write(&file)(error)),
    }
}

/// The numbers of the run logs in `dir`; none when there is no `dir`.
pub(in crate::run) fn run_numbers(dir: &Path) -> io::Result<Vec<u64>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };

    let mut numbers = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        let number = name
            .to_str()
            .and_then(|name| name.strip_suffix(".jsonl"))
            .and_then(run_number);
        numbers.extend(number);
    }

    Ok(numbers)
}

/// The number of the run id `R7`. Written back and compared, so `R07` or `R+7` is no id: it
/// would name another log than its own, or none.
pub(in crate::run) fn run_number(id: &str) -> Option<u64> {
    let rest = id.strip_prefix('R')?;
    if rest.is_empty()
        || (rest.len() > 1 && rest.starts_with('0'))
        || !rest.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    rest.parse().ok()
}

/// A run log's first line, its header. A log of another version is skipped, and named with
/// its version: its header would otherwise fail on its first new field, with a message that
/// hides the real reason.
pub(super) fn parse_header(first: &[u8]) -> std::result::Result<Header, String> {
    let header: Header = parse_versioned(first, LOG_VERSION)
        .or_else(|error| match error {
            Versioned::Other(LOG_VERSION_BEFORE_EFFORT) => {
                parse_versioned(first, LOG_VERSION_BEFORE_EFFORT)
            }
            other => Err(other),
        })
        .map_err(|error| match error {
            Versioned::Other(version) => format!("it is {}", other_version(version, LOG_VERSION)),
            Versioned::Parse(error) => format!("its first line is not a run header ({error})"),
        })?;
    // `Origin` makes the four exclusive when Postil writes a header, and an analysis and a
    // memory draft read-only; this holds a hand edit to it.
    let origins = [
        header.review.is_some(),
        header.follow_up.is_some(),
        header.analysis.is_some(),
        header.remember.is_some(),
        header.plan.is_some(),
    ];
    if origins.into_iter().filter(|set| *set).count() > 1 {
        return Err(
            "its header is more than one of a review, a follow-up, an analysis, a memory \
                    draft, and a plan"
                .to_owned(),
        );
    }

    if header.analysis.is_some() && !header.read_only {
        return Err("its header is an analysis that may change files".to_owned());
    }

    if header.plan.is_some() && !header.read_only {
        return Err("its header is a planning turn that may change files".to_owned());
    }

    if let Some(remember) = &header.remember {
        if !header.read_only {
            return Err("its header is a memory draft that may change files".to_owned());
        }
        if run_number(&remember.of).is_none() {
            return Err(format!(
                "its header drafts a memory after {:?}, which is not a run id",
                remember.of
            ));
        }
    }

    Ok(header)
}

/// The header of the run log `file`, its first line only: a long run's log is not read whole.
pub(in crate::run) fn read_header(file: &Path) -> std::result::Result<Header, String> {
    open_log(file).map(|(header, _)| header)
}

/// Opens the run log `file` and reads its header, its first line: the reader is left at the
/// log's entries. The error says why the header cannot be read.
pub(super) fn open_log(file: &Path) -> std::result::Result<(Header, BufReader<File>), String> {
    let mut first = Vec::new();
    let mut reader = File::open(file)
        .map(BufReader::new)
        .map_err(|error| format!("it cannot be read ({error})"))?;
    reader
        .read_until(b'\n', &mut first)
        .map_err(|error| format!("it cannot be read ({error})"))?;

    // The line keeps its newline: JSON allows whitespace after the value.
    Ok((parse_header(&first)?, reader))
}

/// The highest run number among the logs in `dir`; 0 when there is none.
pub(super) fn highest_run(dir: &Path) -> io::Result<u64> {
    Ok(run_numbers(dir)?.into_iter().max().unwrap_or(0))
}

/// The highest run number ever given, kept as text in `runs/active.lock`, the file every new
/// run locks: logs are deleted with their notes, so the highest log left can be lower. 0 when
/// the file is new or holds no number (a crash tore the write). A crash can also leave an
/// older, lower number. Either way the highest log left then decides, and a deleted run above
/// it can get its number again.
pub(super) fn last_run(active: &mut File) -> io::Result<u64> {
    // Read as bytes: damage that is not UTF-8 is no number too, not an error that would stop
    // every run before `record_last_run` repairs the file.
    let mut bytes = Vec::new();
    active.seek(SeekFrom::Start(0))?;
    active.read_to_end(&mut bytes)?;

    Ok(std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .unwrap_or(0))
}

/// Records `number` as the highest run number given. The caller holds the file's lock.
/// Written over the old text, then cut to its length: a truncate first and a crash would
/// leave the file empty, and without the cut a damaged tail would stay and never parse
/// again. Not synced, like the logs.
pub(super) fn record_last_run(active: &mut File, number: u64) -> io::Result<()> {
    let text = number.to_string();
    active.seek(SeekFrom::Start(0))?;
    active.write_all(text.as_bytes())?;

    active.set_len(text.len() as u64)
}

/// A session update as a log entry; `None` for what the run panel does not show. `kinds`
/// holds each call's kind as last reported, for an update that does not name it: an execute
/// call's command and exit code are kept, and no other call's.
pub(super) fn entry_of(
    update: SessionUpdate,
    root: &Path,
    kinds: &HashMap<String, ToolKind>,
) -> Option<Entry> {
    let entry = match update {
        SessionUpdate::AgentMessageChunk {
            content: ContentBlock::Text { text },
            message_id,
        } => Entry::Message {
            text,
            message: message_id,
        },
        SessionUpdate::AgentThoughtChunk {
            content: ContentBlock::Text { text },
        } => Entry::Thought { text },
        SessionUpdate::ToolCall(call) => {
            let (command, exit) = ran(
                Some(call.kind),
                call.raw_input.as_ref(),
                call.raw_output.as_ref(),
                Some(call.status),
            );
            Entry::Tool {
                command,
                exit,
                id: call.tool_call_id,
                title: call.title,
                tool: call.kind,
                status: call.status,
                places: places(call.locations, root),
                output: outputs(call.content, root),
            }
        }
        SessionUpdate::ToolCallUpdate(update) => {
            let kind = update
                .kind
                .or_else(|| kinds.get(&update.tool_call_id).copied());
            let (command, exit) = ran(
                kind,
                update.raw_input.as_ref(),
                update.raw_output.as_ref(),
                update.status,
            );
            Entry::ToolUpdate {
                command,
                exit,
                id: update.tool_call_id,
                title: update.title,
                tool: update.kind,
                status: update.status,
                places: update.locations.map(|locations| places(locations, root)),
                output: update.content.map(|content| outputs(content, root)),
            }
        }
        SessionUpdate::Plan { entries } => Entry::Plan {
            steps: entries
                .into_iter()
                .map(|entry| Step {
                    content: entry.content,
                    status: entry.status,
                })
                .collect(),
        },
        // An image or a link in a message, usage updates (kept in `RunState.usage` by
        // `record_event`, never shown), and updates the panel does not show.
        SessionUpdate::AgentMessageChunk { .. }
        | SessionUpdate::AgentThoughtChunk { .. }
        | SessionUpdate::UsageUpdate { .. }
        | SessionUpdate::AvailableCommandsUpdate { .. }
        | SessionUpdate::CurrentModeUpdate { .. }
        | SessionUpdate::ConfigOptionUpdate { .. }
        | SessionUpdate::Other => return None,
    };
    Some(entry)
}

/// The command line and the exit code an agent reported for a tool call, when `kind` says it
/// is an execute call: no other call's are kept.
fn ran(
    kind: Option<ToolKind>,
    input: Option<&Value>,
    output: Option<&Value>,
    status: Option<ToolCallStatus>,
) -> (Option<String>, Option<i64>) {
    if kind != Some(ToolKind::Execute) {
        return (None, None);
    }
    let exit = output
        .zip(status)
        .and_then(|(output, status)| exit_of(status, output));

    (input.and_then(logged_command), exit)
}

/// An execute call's command as the log keeps it ([`command_of`]). One started in the background,
/// which has not ended when its call has, is written as a shell would, the `&` on a line of its own
/// so that no comment holds it.
pub(in crate::run) fn logged_command(input: &Value) -> Option<String> {
    let apart = ["run_in_background", "is_background"]
        .iter()
        .any(|key| input.get(key) == Some(&Value::Bool(true)));

    command_of(input).map(|command| if apart { command + "\n&" } else { command })
}

/// The most bytes of a command the log keeps. A heredoc can be megabytes, and a log is read
/// whole. Arbitrary: far above a command line a person reads.
const MAX_COMMAND: usize = 4096;

/// The command line in an execute call's `rawInput`: its `command` field when that is a
/// string with more than blanks, cut to [`MAX_COMMAND`] bytes with a note of its length.
/// Claude's adapter and Grok both send a string there (seen 2026-11-25, through Postil's own
/// connection); neither was seen to send an array, so an array is not read.
pub(super) fn command_of(raw_input: &Value) -> Option<String> {
    let command = raw_input.get("command")?.as_str()?;
    if command.trim().is_empty() {
        return None;
    }

    if command.len() <= MAX_COMMAND {
        return Some(command.to_owned());
    }

    let kept = &command[..command.floor_char_boundary(MAX_COMMAND)];

    Some(format!("{kept}… ({} bytes in all)", command.len()))
}

/// The exit code in the `rawOutput` of a report that says the execute call finished (`status`
/// is that report's own: both agents send the end and the output together, seen 2026-11-25):
/// - Grok's object has `exit_code`. Grok ends a command that exits non-zero as `completed`, so
///   the code is the only sign it failed. Its updates while the command runs carry
///   `exit_code` 0 too, so a call still running has none.
/// - Claude's adapter ends such a command as `failed`, with text whose first line is
///   `Exit code N`; a command that succeeds gets its bare output. That text is read only from
///   a failed call: a command that succeeds can print the same words.
fn exit_of(status: ToolCallStatus, raw_output: &Value) -> Option<i64> {
    match status {
        ToolCallStatus::Completed | ToolCallStatus::Failed => {}
        ToolCallStatus::Pending | ToolCallStatus::InProgress | ToolCallStatus::Other => {
            return None;
        }
    }

    if let Some(code) = raw_output.get("exit_code") {
        return code.as_i64();
    }

    if status != ToolCallStatus::Failed {
        return None;
    }

    let text = raw_output.as_str()?.strip_prefix("Exit code ")?;

    text.lines().next()?.parse().ok()
}

fn places(locations: Vec<Location>, root: &Path) -> Vec<Place> {
    locations
        .into_iter()
        .map(|location| Place {
            path: relative(&location.path, root),
            line: location.line,
        })
        .collect()
}

/// The most bytes of one tool output's text, or of one side of a diff, that the log keeps.
/// A write of a generated file can be megabytes, a tool that reads one prints it all, and an
/// agent may resend the whole content with every update; the log is read whole, and its diffs
/// go into a reviewer's prompt. Arbitrary: far above an edit a person reviews.
pub(super) const MAX_OUTPUT: usize = 64 * 1024;

/// The most bytes of output one tool call records before it ends, over all its updates
/// ([`RunState::without_repeated_output`]): sixteen updates at [`MAX_OUTPUT`].
pub(super) const MAX_CALL_OUTPUT: usize = 16 * MAX_OUTPUT;

/// A tool call's output as last recorded: its digest, the bytes of output the call has
/// recorded in all, and the newest output left out past [`MAX_CALL_OUTPUT`], which the update
/// that ends the call is given when it carries none.
#[derive(Default)]
pub(super) struct Recorded {
    pub(super) digest: Option<u64>,
    pub(super) bytes: usize,
    pub(super) held: Option<Vec<Output>>,
}

/// `text` cut to [`MAX_OUTPUT`] bytes on a character boundary, with a note of its length.
pub(super) fn capped(text: String) -> String {
    if text.len() <= MAX_OUTPUT {
        return text;
    }
    let kept = &text[..text.floor_char_boundary(MAX_OUTPUT)];
    format!("{kept}\n… ({} bytes in all, cut here)", text.len())
}

/// Lines kept on each side of an edit [`capped_diff`] cuts down to.
const DIFF_CONTEXT: usize = 3;

/// The two sides of an edit, each at most about [`MAX_OUTPUT`] bytes. An agent may send whole
/// files, and cutting each at the same length would keep their shared start and drop the
/// change: so the lines both sides open and end with are left out first, but for
/// [`DIFF_CONTEXT`] around the change, each run of them named by a line that reads the same on
/// both sides (a diff shows it as unchanged). Only a change still too long is cut.
pub(super) fn capped_diff(old: Option<String>, new: String) -> (Option<String>, String) {
    let Some(old) = old else {
        return (None, capped(new));
    };
    if old.len() <= MAX_OUTPUT && new.len() <= MAX_OUTPUT {
        return (Some(old), new);
    }

    let old_lines: Vec<&str> = old.split_inclusive('\n').collect();
    let new_lines: Vec<&str> = new.split_inclusive('\n').collect();
    let same_start = old_lines
        .iter()
        .zip(&new_lines)
        .take_while(|(a, b)| a == b)
        .count();
    let most_at_end = old_lines.len().min(new_lines.len()) - same_start;
    let same_end = old_lines
        .iter()
        .rev()
        .zip(new_lines.iter().rev())
        .take(most_at_end)
        .take_while(|(a, b)| a == b)
        .count();

    let lead = same_start.saturating_sub(DIFF_CONTEXT);
    let trail = same_end.saturating_sub(DIFF_CONTEXT);
    let cut = |lines: &[&str]| {
        let mut text = String::new();
        if lead > 0 {
            text.push_str(&format!("… ({lead} lines as before)\n"));
        }

        text.extend(lines[lead..lines.len() - trail].iter().copied());
        if trail > 0 {
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&format!("… ({trail} lines as before)\n"));
        }

        capped(text)
    };

    (Some(cut(&old_lines)), cut(&new_lines))
}

/// The output of a tool call's `content`, each item capped, and at most [`MAX_CALL_OUTPUT`] of
/// them all: past it, the rest are left out and counted, whether or not the update ends the
/// call, as the log is read whole.
pub(super) fn outputs(content: Vec<ToolCallContent>, root: &Path) -> Vec<Output> {
    let mut kept: Vec<Output> = Vec::new();
    let mut size = 0usize;
    let mut left_out = 0usize;
    for output in content.into_iter().filter_map(|content| match content {
        ToolCallContent::Content {
            content: ContentBlock::Text { text },
        } => Some(Output::Text { text: capped(text) }),
        ToolCallContent::Diff {
            path,
            old_text,
            new_text,
        } => {
            let (old_text, new_text) = capped_diff(old_text, new_text);
            Some(Output::Diff {
                path: relative(&path, root),
                old_text,
                new_text,
            })
        }
        ToolCallContent::Content { .. } | ToolCallContent::Other => None,
    }) {
        let bytes = match &output {
            Output::Text { text } => text.len(),
            Output::Diff {
                old_text, new_text, ..
            } => old_text.as_ref().map_or(0, String::len) + new_text.len(),
        };
        if left_out > 0 || (!kept.is_empty() && size + bytes > MAX_CALL_OUTPUT) {
            left_out += 1;
        } else {
            size += bytes;
            kept.push(output);
        }
    }

    if left_out > 0 {
        kept.push(Output::Text {
            text: format!("… ({left_out} more outputs left out of the log)"),
        });
    }

    kept
}

/// `path` relative to `root` when it is inside it; agents report absolute paths.
pub(super) fn relative(path: &str, root: &Path) -> String {
    Path::new(path).strip_prefix(root).map_or_else(
        |_| path.to_owned(),
        |inside| inside.to_string_lossy().into_owned(),
    )
}

pub(super) fn json_line<T: Serialize>(value: &T) -> Vec<u8> {
    let mut line = serde_json::to_vec(value).expect("run entries are plain data");
    line.push(b'\n');
    line
}
