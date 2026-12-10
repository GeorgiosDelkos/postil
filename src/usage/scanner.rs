//! Read-only background scanner for local CLI session transcripts on disk.
//!
//! Reads token, model, duration, and cost counters from the local session directories written
//! by `claude` (`~/.claude/projects`), `codex` (`~/.codex/sessions`), `grok`
//! (`~/.grok/sessions`), and `agy` (`~/.gemini/antigravity-cli/brain`). Sessions started inside
//! Postil's own worktrees (`~/.postil`) or probe scratch folders (`postil-models`,
//! `postil-quota`) are skipped so Postil runs in `usage.jsonl` are never counted twice.
//!
//! Only metadata counters, timestamps, repository paths, and model identifiers are kept in
//! memory; prompt and response text are discarded line by line. Unchanged files are served
//! from an in-memory `(modified, len)` stamp cache so refreshes only parse new or updated
//! transcripts.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
#[cfg(test)]
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use crate::acp::{PromptUsage, UsageCost};
use crate::usage::ledger::{
    LedgerRecord, RECORD_VERSION, RunOrigin, RunOutcome, strip_macos_private,
};
use crate::usage::quota::{QuotaFetch, parse_rfc3339_secs};

/// How long a finished session scan stays fresh before the next open re-scans directory mtimes.
/// Aligned with `quota::CACHE_TTL` so `GET /api/usage` does not enter polling mode just for a
/// session rescan while live quotas are still cached.
const CACHE_TTL: Duration = Duration::from_secs(300);

/// Maximum bytes read from a single JSONL line; longer lines (such as base64 image attachments)
/// are skipped without buffering them whole.
const MAX_LINE_BYTES: usize = if cfg!(test) { 32 << 10 } else { 2 << 20 };

/// Maximum bytes read from a standalone JSON metadata file (`summary.json`, `usage.json`).
const MAX_JSON_FILE_BYTES: u64 = 4 << 20;

/// Grok's proto3 `costUsdTicks` unit: `10^10` ticks per US dollar.
const USD_TICKS_PER_DOLLAR: f64 = 10_000_000_000.0;

#[derive(Clone)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
    /// The `(modified, len)` of each companion file the records were also parsed from, `None`
    /// for one that did not exist: see [`cached_or_parse`].
    companions: Vec<Option<(Option<SystemTime>, u64)>>,
    records: Arc<[LedgerRecord]>,
    /// Where a large transcript's read stopped, to go on from when it grows: a [`Resume`] of
    /// the state its parser keeps (see [`cached_resumable`]).
    resume: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

/// The `(modified, len)` of each of `files`, `None` for one that is not a file.
fn companion_stamps(files: &[PathBuf]) -> Vec<Option<(Option<SystemTime>, u64)>> {
    files
        .iter()
        .map(|file| {
            fs::metadata(file)
                .ok()
                .filter(fs::Metadata::is_file)
                .map(|meta| (meta.modified().ok(), meta.len()))
        })
        .collect()
}

struct ScanState {
    in_flight: bool,
    /// A Refresh asked for while a scan ran, which may have read a transcript before it
    /// changed: the scan goes again when it ends.
    again: bool,
    updated: Option<Instant>,
    records: Arc<Vec<LedgerRecord>>,
    cache: HashMap<PathBuf, FileStamp>,
}

impl Default for ScanState {
    fn default() -> Self {
        Self {
            in_flight: false,
            again: false,
            updated: None,
            records: Arc::new(Vec::new()),
            cache: HashMap::new(),
        }
    }
}

/// Caches and refreshes local CLI session usage records in the background.
pub(crate) struct SessionScanner {
    home: Option<PathBuf>,
    state: Arc<Mutex<ScanState>>,
    #[cfg(test)]
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl SessionScanner {
    /// A disabled scanner that performs no disk I/O (used in benchmarks and unit tests that do
    /// not supply an isolated home directory).
    pub(crate) fn disabled() -> Self {
        Self::new(None)
    }

    /// A scanner rooted at `home` (`$HOME`), or disabled when `None`.
    pub(crate) fn new(home: Option<PathBuf>) -> Self {
        Self {
            home,
            state: Arc::new(Mutex::new(ScanState::default())),
            #[cfg(test)]
            threads: Mutex::new(Vec::new()),
        }
    }

    /// Returns the latest cached CLI session records and whether a background scan is running.
    pub(crate) fn query(&self, fetch: QuotaFetch) -> (Arc<Vec<LedgerRecord>>, bool) {
        let Some(home) = &self.home else {
            return (Arc::new(Vec::new()), false);
        };
        let mut should_scan = false;
        let (records, in_flight) = {
            let mut state = lock(&self.state);
            let stale = state
                .updated
                .is_none_or(|at| matches!(fetch, QuotaFetch::Refresh) || at.elapsed() >= CACHE_TTL);
            if !state.in_flight && stale {
                state.in_flight = true;
                should_scan = true;
            } else if state.in_flight && matches!(fetch, QuotaFetch::Refresh) {
                state.again = true;
            }
            (Arc::clone(&state.records), state.in_flight)
        };
        if should_scan {
            self.spawn_scan(home.clone());
        }
        (records, in_flight)
    }

    fn spawn_scan(&self, home: PathBuf) {
        let shared = Arc::clone(&self.state);
        let spawned = std::thread::Builder::new()
            .name("usage-session-scan".to_owned())
            .spawn(move || {
                // Ends the scan even when a parser panics (in a debug build and the tests: a
                // release build aborts), so the next query starts another.
                let mut ended = ScanEnded::new(&shared);
                let mut cache = std::mem::take(&mut lock(&shared).cache);
                loop {
                    let scanned = scan_home(&home, &mut cache);
                    let mut state = lock(&shared);
                    state.records = Arc::new(scanned);
                    if !std::mem::take(&mut state.again) {
                        state.cache = cache;
                        state.updated = Some(Instant::now());
                        state.in_flight = false;
                        // Disarm before releasing `state` so `Drop` never clears a newer scan
                        // started right after `in_flight` becomes `false`.
                        ended.disarm();
                        break;
                    }
                }
            });
        match spawned {
            #[cfg(test)]
            Ok(handle) => lock(&self.threads).push(handle),
            #[cfg(not(test))]
            Ok(handle) => drop(handle),
            // No scan ran: the next query tries again, rather than after `CACHE_TTL`.
            Err(_) => {
                let mut state = lock(&self.state);
                state.in_flight = false;
                state.again = false;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn join_scans(&self) {
        let handles = std::mem::take(&mut *lock(&self.threads));
        for handle in handles {
            handle.join().expect("session scan thread panicked");
        }
    }
}

impl fmt::Debug for SessionScanner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = lock(&self.state);
        f.debug_struct("SessionScanner")
            .field("enabled", &self.home.is_some())
            .field("in_flight", &state.in_flight)
            .field("records", &state.records.len())
            .finish_non_exhaustive()
    }
}

/// Clears `in_flight` on unwind so a panicking scan never strands future queries. Disarmed
/// on the normal exit path before releasing the mutex so it never clears a newer scan.
struct ScanEnded<'a> {
    state: &'a Mutex<ScanState>,
    armed: bool,
}

impl<'a> ScanEnded<'a> {
    fn new(state: &'a Mutex<ScanState>) -> Self {
        Self { state, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ScanEnded<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut state = lock(self.state);
        state.in_flight = false;
        state.again = false;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn scan_home(home: &Path, cache: &mut HashMap<PathBuf, FileStamp>) -> Vec<LedgerRecord> {
    let postil_dir = PathBuf::from(normalize_cwd(&home.join(".postil").to_string_lossy()));
    let prev: &HashMap<PathBuf, FileStamp> = cache;
    let claude_dir = home.join(".claude/projects");
    let codex_dir = home.join(".codex/sessions");
    let grok_dir = home.join(".grok/sessions");
    let agy_dir = home.join(".gemini/antigravity-cli/brain");

    let (claude, codex, grok, agy) = std::thread::scope(|scope| {
        let postil = &postil_dir;
        let h_claude = scope.spawn(move || {
            let mut next = HashMap::new();
            let mut out = Vec::new();
            scan_claude_projects(&claude_dir, postil, prev, &mut next, &mut out);
            (next, out)
        });
        let h_codex = scope.spawn(move || {
            let mut next = HashMap::new();
            let mut out = Vec::new();
            scan_codex_dir(&codex_dir, postil, prev, &mut next, &mut out);
            (next, out)
        });
        let h_grok = scope.spawn(move || {
            let mut next = HashMap::new();
            let mut out = Vec::new();
            scan_grok_projects(&grok_dir, postil, prev, &mut next, &mut out);
            (next, out)
        });
        let mut agy_next = HashMap::new();
        let mut agy_out = Vec::new();
        scan_antigravity_brain(&agy_dir, postil, prev, &mut agy_next, &mut agy_out);
        (
            h_claude.join().expect("claude scanner does not panic"),
            h_codex.join().expect("codex scanner does not panic"),
            h_grok.join().expect("grok scanner does not panic"),
            (agy_next, agy_out),
        )
    });

    let mut next_cache =
        HashMap::with_capacity(claude.0.len() + codex.0.len() + grok.0.len() + agy.0.len());
    let mut out = Vec::with_capacity(claude.1.len() + codex.1.len() + grok.1.len() + agy.1.len());
    for (part_cache, mut part_out) in [claude, codex, grok, agy] {
        next_cache.extend(part_cache);
        out.append(&mut part_out);
    }
    *cache = next_cache;
    out
}

thread_local! {
    /// Whether a transcript read on this thread failed partway since [`cached_or_parse`] last
    /// cleared it: set by [`for_each_jsonl_line_matching`], so a parse need not pass it back.
    static READ_FAILED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Checks `(modified, len)` on `stamp_file`, and on each of `companions` (other files `parse`
/// reads, which may appear or change on their own), and reuses `prev`'s parsed records when
/// none changed. Records parsed from a read that failed are returned but not cached.
fn cached_or_parse(
    stamp_file: &Path,
    companions: &[PathBuf],
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    parse: impl FnOnce(u64) -> Vec<LedgerRecord>,
) -> Arc<[LedgerRecord]> {
    let Ok(meta) = fs::metadata(stamp_file) else {
        return Arc::from([]);
    };
    if !meta.is_file() {
        return Arc::from([]);
    }
    let modified = meta.modified().ok();
    let len = meta.len();
    let companions = companion_stamps(companions);
    if let Some(hit) = prev.get(stamp_file)
        && hit.len == len
        && hit.modified == modified
        && hit.companions == companions
    {
        let records = Arc::clone(&hit.records);
        next.insert(stamp_file.to_owned(), hit.clone());
        return records;
    }
    let fallback_ts = modified
        .and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    READ_FAILED.set(false);
    let records: Arc<[LedgerRecord]> = Arc::from(parse(fallback_ts));
    // Records from a read that failed partway are used this once, not kept: kept, the file's
    // usage would stay short until it changed again, which a finished session never does.
    if READ_FAILED.replace(false) {
        return records;
    }
    next.insert(
        stamp_file.to_owned(),
        FileStamp {
            modified,
            len,
            companions,
            records: Arc::clone(&records),
            resume: None,
        },
    );
    records
}

/// A transcript this long is kept read up to its end, and a later scan reads only what was
/// appended since. A shorter one is read again whole: cheap, and its state is not kept.
const RESUME_MIN_BYTES: u64 = if cfg!(test) { 1 } else { 1 << 20 };

/// The state `acc` a parser derived from a transcript read up to `offset`, the end of its last
/// whole line, in the file `file` (device and inode): a session's transcript only grows, so
/// the next read goes on from there. A file replaced (another inode) or cut shorter is read
/// again whole.
#[derive(Clone)]
struct Resume<A> {
    file: (u64, u64),
    offset: u64,
    acc: A,
    /// The session ran inside `~/.postil`: none of it is counted, and nothing more is read.
    skipped: bool,
}

/// Reads the lines of the transcript at `path` into a parser's state with `read_line`, from
/// where `from` stopped, or from the start when `None`. `read_line` returns false to read no
/// more, setting its flag when the session is Postil's own. Returns the state, whether it was
/// skipped so, and with `keep` the state to go on from next time: as of the end of the last
/// whole line, so a line still being written is read again then. Lines too long to hold go to
/// `oversize`, as in [`read_lines`].
fn read_on<A: Clone + Default>(
    path: &Path,
    from: Option<Resume<A>>,
    keep: bool,
    mut read_line: impl FnMut(&[u8], &mut A, &mut bool) -> bool,
    oversize: impl FnMut(&mut dyn Read) -> Option<Vec<u8>>,
) -> (A, bool, Option<Resume<A>>) {
    let (start, mut acc) = from.map_or((0, A::default()), |from| (from.offset, from.acc));
    let mut skipped = false;
    // The state before the line that is not whole yet: only the last can be.
    let mut before_partial: Option<A> = None;
    let offset = read_lines(
        path,
        start,
        |line, whole| {
            if !whole {
                before_partial = Some(acc.clone());
            }
            read_line(line, &mut acc, &mut skipped)
        },
        oversize,
    );
    // No read goes on from a skipped transcript (`cached_resumable`): its cwd, on the first
    // line that has one, was read here.
    let resume = keep.then(|| Resume {
        file: (0, 0),
        offset,
        acc: before_partial.unwrap_or_else(|| acc.clone()),
        skipped,
    });
    (acc, skipped, resume)
}

/// As [`cached_or_parse`] for a transcript that only grows, read on from where the last read
/// stopped when it has only grown since. `parse` gets the fallback time, the read to go on from
/// (`None`: from the start), and whether its state is worth keeping; it returns the records
/// and the state to go on from next time.
fn cached_resumable<A: Clone + Send + Sync + 'static>(
    path: &Path,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    parse: impl FnOnce(u64, Option<Resume<A>>, bool) -> (Vec<LedgerRecord>, Option<Resume<A>>),
) -> Arc<[LedgerRecord]> {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = fs::metadata(path) else {
        return Arc::from([]);
    };
    if !meta.is_file() {
        return Arc::from([]);
    }
    let modified = meta.modified().ok();
    let len = meta.len();
    let file = (meta.dev(), meta.ino());
    let hit = prev.get(path);
    if let Some(hit) = hit
        && hit.len == len
        && hit.modified == modified
    {
        let records = Arc::clone(&hit.records);
        next.insert(path.to_owned(), hit.clone());
        return records;
    }
    let fallback_ts = modified
        .and_then(|m| m.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());
    let from = hit
        .and_then(|hit| hit.resume.as_deref())
        .and_then(<dyn std::any::Any + Send + Sync>::downcast_ref::<Resume<A>>)
        .filter(|resume| resume.file == file && resume.offset <= len)
        .cloned();
    READ_FAILED.set(false);
    let (records, resume) = match from {
        Some(resume) if resume.skipped => (Vec::new(), Some(resume)),
        from => parse(fallback_ts, from, len >= RESUME_MIN_BYTES),
    };
    let records: Arc<[LedgerRecord]> = Arc::from(records);
    if READ_FAILED.replace(false) {
        return records;
    }
    let resume = resume
        .map(|resume| Arc::new(Resume { file, ..resume }) as Arc<dyn std::any::Any + Send + Sync>);
    next.insert(
        path.to_owned(),
        FileStamp {
            modified,
            len,
            companions: Vec::new(),
            records: Arc::clone(&records),
            resume,
        },
    );
    records
}

/// Whose transcript a Claude file is: the session's id, and `~/.postil`, inside which a
/// session is Postil's own and not counted.
struct ClaudeSession<'a> {
    id: &'a str,
    postil_dir: &'a Path,
}

/// As [`cached_resumable`] for a Claude transcript. `secondary` marks its records as a
/// subagent's (see [`scan_claude_subagents`]).
fn cached_claude(
    path: &Path,
    session: &ClaudeSession<'_>,
    secondary: bool,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
) -> Arc<[LedgerRecord]> {
    cached_resumable(path, prev, next, |fallback_ts, from, keep| {
        let (mut records, resume) = parse_claude_from(path, session, fallback_ts, from, keep);
        for record in &mut records {
            record.secondary_model |= secondary;
        }
        (records, resume)
    })
}

/// Resolves symlinks on `cwd` (or its deepest existing ancestor when a subdirectory was
/// removed) so CLI transcripts match `git rev-parse --show-toplevel` on symlinked paths.
fn normalize_cwd(cwd: &str) -> String {
    if cwd.is_empty() {
        return String::new();
    }
    let path = Path::new(cwd);
    if let Ok(real) = fs::canonicalize(path) {
        return real.to_string_lossy().into_owned();
    }
    for ancestor in path.ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() || ancestor == Path::new("/") {
            break;
        }
        if let Ok(real_base) = fs::canonicalize(ancestor)
            && let Ok(rel) = path.strip_prefix(ancestor)
        {
            return real_base.join(rel).to_string_lossy().into_owned();
        }
    }
    cwd.to_owned()
}

/// Whether `cwd` belongs to Postil's own worktrees (`~/.postil`, or external-volume
/// `/Volumes/.../.postil/worktrees/...`) or probe scratch directories (`postil-models`,
/// `postil-quota`).
fn should_skip_cwd(cwd: &str, postil_dir: &Path) -> bool {
    if cwd.is_empty() {
        return false;
    }
    let path = Path::new(cwd);
    if path.starts_with(postil_dir) {
        return true;
    }
    let norm_cwd = Path::new(strip_macos_private(cwd));
    let norm_postil = postil_dir.to_str().map(strip_macos_private).map(Path::new);
    if norm_postil.is_some_and(|base| norm_cwd.starts_with(base)) {
        return true;
    }
    let mut prev_was_postil = false;
    for comp in path.components() {
        let part = comp.as_os_str().to_str();
        if prev_was_postil && part == Some("worktrees") {
            return true;
        }
        prev_was_postil = part == Some(".postil");
    }
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| matches!(name, "postil-models" | "postil-quota"))
}

// ---- Claude (`~/.claude/projects/<dir>/*.jsonl`) --------------------------------------------

fn scan_claude_projects(
    projects_dir: &Path,
    postil_dir: &Path,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    out: &mut Vec<LedgerRecord>,
) {
    let Ok(projects) = fs::read_dir(projects_dir) else {
        return;
    };
    for project in projects.flatten() {
        let Ok(kind) = project.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(project.path()) else {
            continue;
        };
        let first = out.len();
        let mut sessions_with_subagents = Vec::new();
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                sessions_with_subagents.push(path);
                continue;
            }
            if !kind.is_file() || path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let id = file_stem_id(&path, "claude");
            let session = ClaudeSession {
                id: &id,
                postil_dir,
            };
            let records = cached_claude(&path, &session, false, prev, next);
            out.extend_from_slice(&records);
        }
        // A session read from its `cost-state` already counts every request of its process,
        // its subagents' too: theirs would count twice. (Not every such record has a cost.)
        let priced: HashSet<String> = out[first..]
            .iter()
            .filter(|record| record.whole_process)
            .map(|record| record.run_id.clone())
            .collect();
        for session_dir in sessions_with_subagents {
            let run_id = format!("cli:{}", file_stem_id(&session_dir, "claude"));
            if !priced.contains(&run_id) {
                scan_claude_subagents(&session_dir, postil_dir, prev, next, out);
            }
        }
    }
}

/// The transcripts of a session's subagents, `<project>/<session>/subagents/*.jsonl`: their
/// requests are in no line of the session's own file. Each is cached on its own file, and its
/// records carry the session's id and count as more model rows of that session, not as
/// sessions of their own.
fn scan_claude_subagents(
    session_dir: &Path,
    postil_dir: &Path,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    out: &mut Vec<LedgerRecord>,
) {
    let Ok(entries) = fs::read_dir(session_dir.join("subagents")) else {
        return;
    };
    let session_id = file_stem_id(session_dir, "claude");
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|k| k.is_file())
            || path.extension().and_then(|e| e.to_str()) != Some("jsonl")
        {
            continue;
        }
        let session = ClaudeSession {
            id: &session_id,
            postil_dir,
        };
        let records = cached_claude(&path, &session, true, prev, next);
        out.extend_from_slice(&records);
    }
}

#[derive(Clone, Default)]
struct ClaudeAccum {
    cwd: String,
    first_ts: Option<u64>,
    last_ts: Option<u64>,
    tool_calls: u64,
    tool_calls_by_model: BTreeMap<String, u64>,
    cost_state: Option<Value>,
    requests: BTreeMap<String, (String, PromptUsage)>,
    anon_seq: u64,
}

/// A typed Claude transcript line parsed in one pass without building a full `Value` tree.
/// `message` is borrowed as a raw JSON slice so non-assistant lines (prompts, tool results)
/// never allocate or buffer `message`; only `"assistant"` lines parse [`ClaudeMessage`].
#[derive(serde::Deserialize)]
struct ClaudeLine<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "str_or_none")]
    kind: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    timestamp: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    cwd: Option<std::borrow::Cow<'a, str>>,
    #[serde(
        rename = "requestId",
        default,
        borrow,
        deserialize_with = "str_or_none"
    )]
    request_id: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow)]
    message: Option<&'a serde_json::value::RawValue>,
}

#[derive(serde::Deserialize)]
struct ClaudeMessage<'a> {
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    id: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    model: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, deserialize_with = "value_or_none")]
    usage: Option<ClaudeUsage>,
    #[serde(default, deserialize_with = "tool_uses")]
    content: u64,
}

#[derive(serde::Deserialize)]
struct ClaudeUsage {
    #[serde(default, deserialize_with = "u64_or_none")]
    input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "u64_or_none")]
    cache_read_input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "u64_or_none")]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "u64_or_none")]
    output_tokens: Option<u64>,
    #[serde(default, deserialize_with = "value_or_none")]
    output_tokens_details: Option<ClaudeOutputDetails>,
}

#[derive(serde::Deserialize)]
struct ClaudeOutputDetails {
    #[serde(default, deserialize_with = "u64_or_none")]
    thinking_tokens: Option<u64>,
}

/// A string field, or `None` for any other value, which is skipped without being kept.
fn str_or_none<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<std::borrow::Cow<'de, str>>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum StrOrOther<'a> {
        Str(#[serde(borrow)] std::borrow::Cow<'a, str>),
        Other(serde::de::IgnoredAny),
    }
    Ok(
        match <StrOrOther<'_> as serde::Deserialize>::deserialize(deserializer)? {
            StrOrOther::Str(text) => Some(text),
            StrOrOther::Other(_) => None,
        },
    )
}

/// A `u64` field, or `None` for any other value, skipped without failing the line.
fn u64_or_none<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum IntOrOther {
        Int(u64),
        Other(serde::de::IgnoredAny),
    }
    Ok(
        match <IntOrOther as serde::Deserialize>::deserialize(deserializer)? {
            IntOrOther::Int(n) => Some(n),
            IntOrOther::Other(_) => None,
        },
    )
}

/// A typed value `T`, or `None` for any other JSON shape, skipped without failing the line.
fn value_or_none<'de, T: serde::Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum TypedOrOther<T> {
        Typed(T),
        Other(serde::de::IgnoredAny),
    }
    Ok(
        match <TypedOrOther<T> as serde::Deserialize>::deserialize(deserializer)? {
            TypedOrOther::Typed(value) => Some(value),
            TypedOrOther::Other(_) => None,
        },
    )
}

/// Counts array elements while skipping every item's body without allocating it.
fn seq_len_or_zero<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    struct Count;
    impl<'de> serde::de::Visitor<'de> for Count {
        type Value = u64;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a JSON array or other value")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<u64, A::Error> {
            let mut count = 0u64;
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                count += 1;
            }
            Ok(count)
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<u64, A::Error> {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(0)
        }
    }
    deserializer.deserialize_any(Count)
}

/// The records of one Claude transcript at `path`, of `session`, read from
/// where `from` stopped (whole when `None`). With `keep`, also the state to go on from next
/// time: as of the end of its last whole line, so a line still being written is read again.
fn parse_claude_from(
    path: &Path,
    session: &ClaudeSession<'_>,
    fallback_ts: u64,
    from: Option<Resume<ClaudeAccum>>,
    keep: bool,
) -> (Vec<LedgerRecord>, Option<Resume<ClaudeAccum>>) {
    let (acc, skipped, resume) = read_on(
        path,
        from,
        keep,
        |line, acc, skipped| read_claude_line(line, acc, skipped, session.postil_dir),
        claude_long_line,
    );
    if skipped {
        return (Vec::new(), resume);
    }
    if let Some(cost_state) = &acc.cost_state
        && let Some(records) = claude_from_cost_state(cost_state, &acc, session.id, fallback_ts)
    {
        return (records, resume);
    }
    (claude_from_requests(acc, session.id, fallback_ts), resume)
}

/// Reads one line of a Claude transcript into `acc`. Returns false to read no more: the
/// session ran inside `~/.postil`, which `skipped` then says.
fn read_claude_line(
    line: &[u8],
    acc: &mut ClaudeAccum,
    skipped: &mut bool,
    postil_dir: &Path,
) -> bool {
    // Most of a transcript's bytes are prompts, thinking text, and tool outputs. Parse every
    // line once into a typed `ClaudeLine` so assistant lines never build a full `Value` tree;
    // only the rare `cost-state` summary line parses as `Value`.
    let Ok(parsed) = serde_json::from_slice::<ClaudeLine<'_>>(line) else {
        return true;
    };
    if acc.cwd.is_empty()
        && let Some(cwd) = parsed.cwd.as_deref().filter(|s| !s.is_empty())
    {
        acc.cwd = normalize_cwd(cwd);
        if should_skip_cwd(&acc.cwd, postil_dir) {
            *skipped = true;
            return false;
        }
    }
    if let Some(ts) = parsed.timestamp.as_deref().and_then(parse_rfc3339_secs) {
        acc.first_ts = Some(acc.first_ts.map_or(ts, |prev| prev.min(ts)));
        acc.last_ts = Some(acc.last_ts.map_or(ts, |prev| prev.max(ts)));
    }
    match parsed.kind.as_deref() {
        Some("cost-state") => {
            if let Ok(entry) = serde_json::from_slice::<Value>(line) {
                acc.cost_state = Some(entry);
            }
        }
        Some("assistant") => {
            if let Some(raw) = parsed.message
                && let Ok(msg) = serde_json::from_str::<ClaudeMessage<'_>>(raw.get())
            {
                record_claude_assistant(parsed.request_id.as_deref(), &msg, acc);
            }
        }
        _ => {}
    }
    true
}

/// A Claude transcript line too long to hold (a tool call writing a large file, say): what
/// [`read_claude_line`] reads of it, as a short line, its content's blocks read for their
/// kind only and the rest passed over as it streams. `None` when it is not such an object.
fn claude_long_line(line: &mut dyn Read) -> Option<Vec<u8>> {
    #[derive(serde::Deserialize)]
    struct Line {
        #[serde(rename = "type", default, deserialize_with = "string_or_none")]
        kind: Option<String>,
        #[serde(default, deserialize_with = "string_or_none")]
        timestamp: Option<String>,
        #[serde(default, deserialize_with = "string_or_none")]
        cwd: Option<String>,
        #[serde(rename = "requestId", default, deserialize_with = "string_or_none")]
        request_id: Option<String>,
        #[serde(default)]
        message: Option<Message>,
    }
    #[derive(serde::Deserialize)]
    struct Message {
        #[serde(default, deserialize_with = "string_or_none")]
        id: Option<String>,
        #[serde(default, deserialize_with = "string_or_none")]
        model: Option<String>,
        #[serde(default)]
        usage: Option<Value>,
        #[serde(default, deserialize_with = "tool_uses")]
        content: u64,
    }
    let mut stream = serde_json::Deserializer::from_reader(line);
    let read = <Line as serde::Deserialize>::deserialize(&mut stream).ok()?;
    let message = read.message.map(|message| {
        let blocks = usize::try_from(message.content).unwrap_or(usize::MAX);
        serde_json::json!({
            "id": message.id,
            "model": message.model,
            "usage": message.usage,
            "content": vec![serde_json::json!({ "type": "tool_use" }); blocks],
        })
    });
    serde_json::to_vec(&serde_json::json!({
        "type": read.kind,
        "timestamp": read.timestamp,
        "cwd": read.cwd,
        "requestId": read.request_id,
        "message": message,
    }))
    .ok()
}

/// As [`str_or_none`], owned: for a line read from a stream.
fn string_or_none<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(str_or_none(deserializer)?.map(std::borrow::Cow::into_owned))
}

struct IsTypeKey(bool);
impl<'de> serde::Deserialize<'de> for IsTypeKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl serde::de::Visitor<'_> for KeyVisitor {
            type Value = bool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a content block field name")
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<bool, E> {
                Ok(value == "type")
            }
        }
        deserializer.deserialize_identifier(KeyVisitor).map(Self)
    }
}

struct IsToolUse(bool);
impl<'de> serde::Deserialize<'de> for IsToolUse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KindVisitor;
        impl<'de> serde::de::Visitor<'de> for KindVisitor {
            type Value = bool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a content block type")
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<bool, E> {
                Ok(value == "tool_use")
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(false)
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(false)
            }
        }
        deserializer.deserialize_any(KindVisitor).map(Self)
    }
}

struct BlockToolUse(bool);
impl<'de> serde::Deserialize<'de> for BlockToolUse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BlockVisitor;
        impl<'de> serde::de::Visitor<'de> for BlockVisitor {
            type Value = bool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a content block")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
                let mut is_tool_use = false;
                while let Some(IsTypeKey(is_type)) = map.next_key::<IsTypeKey>()? {
                    if is_type {
                        is_tool_use = map.next_value::<IsToolUse>()?.0;
                    } else {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(is_tool_use)
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(false)
            }
        }
        deserializer.deserialize_any(BlockVisitor).map(Self)
    }
}

/// How many of a message's content blocks are tool calls, each block read for its `type`
/// alone and the rest of it (a whole file's text) passed over as it streams without buffering.
/// Non-array content or non-object elements count as zero without failing the message.
fn tool_uses<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    struct Count;
    impl<'de> serde::de::Visitor<'de> for Count {
        type Value = u64;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a message's content")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<u64, A::Error> {
            let mut calls = 0u64;
            while let Some(BlockToolUse(is_tool_use)) = seq.next_element::<BlockToolUse>()? {
                if is_tool_use {
                    calls += 1;
                }
            }
            Ok(calls)
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<u64, A::Error> {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(0)
        }
    }
    deserializer.deserialize_any(Count)
}

fn record_claude_assistant(
    request_id: Option<&str>,
    msg: &ClaudeMessage<'_>,
    acc: &mut ClaudeAccum,
) {
    let model = msg
        .model
        .as_deref()
        .filter(|m| !m.is_empty() && !m.starts_with('<'))
        .unwrap_or("Default");
    if msg.content > 0 {
        acc.tool_calls = acc.tool_calls.saturating_add(msg.content);
        let entry = acc.tool_calls_by_model.entry(model.to_owned()).or_insert(0);
        *entry = entry.saturating_add(msg.content);
    }
    let Some(usage) = msg.usage.as_ref() else {
        return;
    };
    let raw_in = usage.input_tokens.unwrap_or(0);
    let cache_r = usage.cache_read_input_tokens.unwrap_or(0);
    let cache_w = usage.cache_creation_input_tokens.unwrap_or(0);
    let out_tok = usage.output_tokens.unwrap_or(0);
    let thought = usage
        .output_tokens_details
        .as_ref()
        .and_then(|d| d.thinking_tokens);
    let in_tok = raw_in.saturating_add(cache_r).saturating_add(cache_w);
    let total = in_tok.saturating_add(out_tok);
    if total == 0 {
        return;
    }
    let req_key = request_id
        .or(msg.id.as_deref())
        .filter(|s| !s.is_empty())
        .map_or_else(
            || {
                acc.anon_seq += 1;
                format!("anon-{}", acc.anon_seq)
            },
            str::to_owned,
        );
    acc.requests.insert(
        req_key,
        (
            model.to_owned(),
            PromptUsage {
                input_tokens: Some(in_tok),
                output_tokens: Some(out_tok),
                cached_read_tokens: (cache_r > 0).then_some(cache_r),
                cached_write_tokens: (cache_w > 0).then_some(cache_w),
                thought_tokens: thought.filter(|&n| n > 0),
                total_tokens: Some(total),
            },
        ),
    );
}

fn claude_from_cost_state(
    state: &Value,
    acc: &ClaudeAccum,
    session_id: &str,
    fallback_ts: u64,
) -> Option<Vec<LedgerRecord>> {
    let models = state.get("modelUsage")?.as_object()?;
    let started_at = u64_of(state, "startTime")
        .map(|ms| ms / 1000)
        .or(acc.first_ts)
        .unwrap_or(fallback_ts);
    let duration = u64_of(state, "totalDuration").map_or_else(
        || acc.last_ts.unwrap_or(started_at).saturating_sub(started_at),
        |ms| ms / 1000,
    );

    let mut entries = Vec::new();
    for (model_name, bucket) in models {
        let raw_in = u64_of(bucket, "inputTokens").unwrap_or(0);
        let cache_r = u64_of(bucket, "cacheReadInputTokens").unwrap_or(0);
        let cache_w = u64_of(bucket, "cacheCreationInputTokens").unwrap_or(0);
        let out_tok = u64_of(bucket, "outputTokens").unwrap_or(0);
        let thought = u64_of(bucket, "thinkingTokens").unwrap_or(0);
        let in_tok = raw_in.saturating_add(cache_r).saturating_add(cache_w);
        let total = in_tok.saturating_add(out_tok);
        let cost_usd = bucket
            .get("costUSD")
            .and_then(Value::as_f64)
            .filter(|&c| c.is_finite() && c > 0.0);
        if total == 0 && cost_usd.is_none() {
            continue;
        }
        entries.push((
            model_name.clone(),
            PromptUsage {
                input_tokens: Some(in_tok),
                output_tokens: Some(out_tok),
                cached_read_tokens: (cache_r > 0).then_some(cache_r),
                cached_write_tokens: (cache_w > 0).then_some(cache_w),
                thought_tokens: (thought > 0).then_some(thought),
                total_tokens: Some(total),
            },
            cost_usd,
        ));
    }
    if entries.is_empty() {
        return None;
    }
    // Primary model gets the session duration (and any unattributed tool calls): the model
    // with the most tokens rather than whichever name sorts first alphabetically.
    let primary_idx = entries
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            a.1.total_tokens
                .unwrap_or(0)
                .cmp(&b.1.total_tokens.unwrap_or(0))
                .then_with(|| b.0.cmp(&a.0))
        })
        .map_or(0, |(idx, _)| idx);
    let assigned_tools: u64 = entries
        .iter()
        .map(|(name, _, _)| acc.tool_calls_by_model.get(name).copied().unwrap_or(0))
        .sum();
    let leftover_tools = acc.tool_calls.saturating_sub(assigned_tools);

    let out: Vec<LedgerRecord> = entries
        .into_iter()
        .enumerate()
        .map(|(idx, (model_name, tokens, cost_usd))| {
            let secondary = idx != primary_idx;
            let model_tools = acc
                .tool_calls_by_model
                .get(&model_name)
                .copied()
                .unwrap_or(0);
            LedgerRecord {
                version: RECORD_VERSION,
                run_id: format!("cli:{session_id}"),
                repo: acc.cwd.clone(),
                agent: "Claude".to_owned(),
                model: Some(model_name),
                origin: RunOrigin::Notes,
                outcome: RunOutcome::Ended,
                started_at,
                ended_at: if secondary {
                    started_at
                } else {
                    started_at.saturating_add(duration)
                },
                tokens,
                context_used: None,
                context_size: None,
                cost: cost_usd.map(usd),
                tool_calls: if secondary {
                    model_tools
                } else {
                    model_tools.saturating_add(leftover_tools)
                },
                secondary_model: secondary,
                whole_process: true,
            }
        })
        .collect();
    Some(out)
}

fn claude_from_requests(acc: ClaudeAccum, session_id: &str, fallback_ts: u64) -> Vec<LedgerRecord> {
    let mut by_model: BTreeMap<String, PromptUsage> = BTreeMap::new();
    for (model, usage) in acc.requests.into_values() {
        add_prompt_usage(by_model.entry(model).or_default(), &usage);
    }
    if by_model.is_empty() {
        return Vec::new();
    }
    let started_at = acc.first_ts.unwrap_or(fallback_ts);
    let ended_at = acc.last_ts.unwrap_or(started_at).max(started_at);
    let entries: Vec<(String, PromptUsage)> = by_model.into_iter().collect();
    let primary_idx = entries
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            a.1.total_tokens
                .unwrap_or(0)
                .cmp(&b.1.total_tokens.unwrap_or(0))
                .then_with(|| b.0.cmp(&a.0))
        })
        .map_or(0, |(idx, _)| idx);
    let assigned_tools: u64 = entries
        .iter()
        .map(|(name, _)| acc.tool_calls_by_model.get(name).copied().unwrap_or(0))
        .sum();
    let leftover_tools = acc.tool_calls.saturating_sub(assigned_tools);

    entries
        .into_iter()
        .enumerate()
        .map(|(idx, (model, tokens))| {
            let secondary = idx != primary_idx;
            let model_tools = acc.tool_calls_by_model.get(&model).copied().unwrap_or(0);
            LedgerRecord {
                version: RECORD_VERSION,
                run_id: format!("cli:{session_id}"),
                repo: acc.cwd.clone(),
                agent: "Claude".to_owned(),
                model: Some(model),
                origin: RunOrigin::Notes,
                outcome: RunOutcome::Ended,
                started_at,
                ended_at: if secondary { started_at } else { ended_at },
                tokens,
                context_used: None,
                context_size: None,
                cost: None,
                tool_calls: if secondary {
                    model_tools
                } else {
                    model_tools.saturating_add(leftover_tools)
                },
                secondary_model: secondary,
                whole_process: false,
            }
        })
        .collect()
}

// ---- Codex (`~/.codex/sessions/**/*.jsonl`) -------------------------------------------------

struct CodexWalk<'a> {
    postil_dir: &'a Path,
    prev: &'a HashMap<PathBuf, FileStamp>,
    next: &'a mut HashMap<PathBuf, FileStamp>,
    out: &'a mut Vec<LedgerRecord>,
}

fn scan_codex_dir(
    dir: &Path,
    postil_dir: &Path,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    out: &mut Vec<LedgerRecord>,
) {
    let mut walk = CodexWalk {
        postil_dir,
        prev,
        next,
        out,
    };
    walk_codex(dir, 0, &mut walk);
}

fn walk_codex(dir: &Path, depth: u8, walk: &mut CodexWalk<'_>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            walk_codex(&path, depth + 1, walk);
        } else if kind.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            let postil_dir = walk.postil_dir;
            let records =
                cached_resumable(&path, walk.prev, walk.next, |fallback_ts, from, keep| {
                    parse_codex_from(&path, postil_dir, fallback_ts, from, keep)
                });
            walk.out.extend_from_slice(&records);
        }
    }
}

/// What every line of a Codex transcript is read for: its kind, its time, and its payload,
/// left unparsed until its kind asks for it. A field of another type than a string reads as
/// absent, as `Value::as_str` would have it.
#[derive(serde::Deserialize)]
struct CodexLine<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "str_or_none")]
    kind: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    timestamp: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow)]
    payload: Option<&'a serde_json::value::RawValue>,
}

/// A Codex payload read for its `type` alone: the rest (a tool's whole output, say) is passed
/// over without being copied into a `Value`.
#[derive(serde::Deserialize)]
struct CodexPayloadKind<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "str_or_none")]
    kind: Option<std::borrow::Cow<'a, str>>,
}

/// The `type` of a Codex payload, `None` when it has none or is not an object.
fn codex_payload_kind(payload: &serde_json::value::RawValue) -> Option<std::borrow::Cow<'_, str>> {
    serde_json::from_str::<CodexPayloadKind<'_>>(payload.get())
        .ok()
        .and_then(|head| head.kind)
}

/// What a Codex transcript's lines are read into. Its `token_count` events are running
/// totals, so the last one read is the session's.
#[derive(Clone, Default)]
struct CodexAccum {
    cwd: String,
    model: Option<String>,
    first_ts: Option<u64>,
    last_ts: Option<u64>,
    tool_calls: u64,
    last_usage: Option<PromptUsage>,
}

/// The record of one Codex transcript at `path`, read from where `from` stopped (whole when
/// `None`), and with `keep` the state to go on from next time, as [`read_on`] gives it.
fn parse_codex_from(
    path: &Path,
    postil_dir: &Path,
    fallback_ts: u64,
    from: Option<Resume<CodexAccum>>,
    keep: bool,
) -> (Vec<LedgerRecord>, Option<Resume<CodexAccum>>) {
    let (acc, skipped, resume) = read_on(
        path,
        from,
        keep,
        |line, acc, skipped| read_codex_line(line, acc, skipped, postil_dir),
        |_| None,
    );
    if skipped || should_skip_cwd(&acc.cwd, postil_dir) {
        return (Vec::new(), resume);
    }
    let Some(tokens) = acc.last_usage else {
        return (Vec::new(), resume);
    };
    let started_at = acc.first_ts.unwrap_or(fallback_ts);
    let ended_at = acc.last_ts.unwrap_or(started_at).max(started_at);
    let record = LedgerRecord {
        version: RECORD_VERSION,
        run_id: format!("cli:{}", file_stem_id(path, "codex")),
        repo: acc.cwd,
        agent: "Codex".to_owned(),
        model: acc.model,
        origin: RunOrigin::Notes,
        outcome: RunOutcome::Ended,
        started_at,
        ended_at,
        tokens,
        context_used: None,
        context_size: None,
        cost: None,
        tool_calls: acc.tool_calls,
        secondary_model: false,
        whole_process: false,
    };
    (vec![record], resume)
}

/// Reads one line of a Codex transcript into `acc`. Returns false to read no more: the session
/// ran inside `~/.postil`, which `skipped` then says.
fn read_codex_line(
    line: &[u8],
    acc: &mut CodexAccum,
    skipped: &mut bool,
    postil_dir: &Path,
) -> bool {
    // Most of a transcript's bytes are tool calls' outputs, read only for their kind: each line
    // is read for its head, and its payload parsed only as far as its kind needs.
    let Ok(entry) = serde_json::from_slice::<CodexLine<'_>>(line) else {
        return true;
    };
    if let Some(ts) = entry.timestamp.as_deref().and_then(parse_rfc3339_secs) {
        acc.first_ts = Some(acc.first_ts.map_or(ts, |prev| prev.min(ts)));
        acc.last_ts = Some(acc.last_ts.map_or(ts, |prev| prev.max(ts)));
    }
    let Some(payload) = entry.payload.filter(|raw| raw.get().starts_with('{')) else {
        return true;
    };
    match entry.kind.as_deref() {
        Some("session_meta" | "turn_context") => {
            let Ok(payload) = serde_json::from_str::<Value>(payload.get()) else {
                return true;
            };
            if acc.cwd.is_empty()
                && let Some(dir) = payload.get("cwd").and_then(Value::as_str)
            {
                acc.cwd = normalize_cwd(dir);
                if should_skip_cwd(&acc.cwd, postil_dir) {
                    *skipped = true;
                    return false;
                }
            }
            if let Some(m) = payload
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                acc.model = Some(m.to_owned());
            }
        }
        Some("response_item") => {
            if matches!(
                codex_payload_kind(payload).as_deref(),
                Some("function_call" | "custom_tool_call")
            ) {
                acc.tool_calls += 1;
            }
        }
        Some("event_msg") if codex_payload_kind(payload).as_deref() == Some("token_count") => {
            if let Ok(payload) = serde_json::from_str::<Value>(payload.get())
                && let Some(total_obj) = payload
                    .get("info")
                    .and_then(|info| info.get("total_token_usage"))
                    .filter(|v| v.is_object())
                && let Some(parsed) = parse_codex_token_usage(total_obj)
            {
                acc.last_usage = Some(parsed);
            }
        }
        _ => {}
    }
    true
}

fn parse_codex_token_usage(obj: &Value) -> Option<PromptUsage> {
    let in_tok = u64_of(obj, "input_tokens").unwrap_or(0);
    let cache_r = u64_of(obj, "cached_input_tokens").unwrap_or(0);
    let out_tok = u64_of(obj, "output_tokens").unwrap_or(0);
    let thought = u64_of(obj, "reasoning_output_tokens").unwrap_or(0);
    let total = u64_of(obj, "total_tokens").unwrap_or_else(|| in_tok.saturating_add(out_tok));
    (total > 0).then_some(PromptUsage {
        input_tokens: Some(in_tok),
        output_tokens: Some(out_tok),
        cached_read_tokens: (cache_r > 0).then_some(cache_r),
        cached_write_tokens: None,
        thought_tokens: (thought > 0).then_some(thought),
        total_tokens: Some(total),
    })
}

// ---- Grok (`~/.grok/sessions/<encoded-cwd>/<session-id>/`) ----------------------------------

fn scan_grok_projects(
    sessions_dir: &Path,
    postil_dir: &Path,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    out: &mut Vec<LedgerRecord>,
) {
    let Ok(projects) = fs::read_dir(sessions_dir) else {
        return;
    };
    for project in projects.flatten() {
        let Ok(kind) = project.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let encoded_name = project.file_name().to_string_lossy().into_owned();
        let decoded_dir = normalize_cwd(&percent_decode_path(&encoded_name));
        if should_skip_cwd(&decoded_dir, postil_dir) {
            continue;
        }
        let Ok(sessions) = fs::read_dir(project.path()) else {
            continue;
        };
        for session in sessions.flatten() {
            if !session.file_type().is_ok_and(|k| k.is_dir()) {
                continue;
            }
            let session_dir = session.path();
            let usage_file = session_dir.join("usage.json");
            // The summary (the session's folder) and the signals (written as it ends) come and
            // change apart from the usage.
            let companions = [
                session_dir.join("summary.json"),
                session_dir.join("signals.json"),
            ];
            let records = cached_or_parse(&usage_file, &companions, prev, next, |fallback_ts| {
                parse_grok_session(&session_dir, &decoded_dir, postil_dir, fallback_ts)
            });
            out.extend_from_slice(&records);
        }
    }
}

fn parse_grok_session(
    session_dir: &Path,
    decoded_dir: &str,
    postil_dir: &Path,
    fallback_ts: u64,
) -> Vec<LedgerRecord> {
    let Some(usage_json) = read_small_json(&session_dir.join("usage.json")) else {
        return Vec::new();
    };
    let summary_json = read_small_json(&session_dir.join("summary.json"));
    let signals_json = read_small_json(&session_dir.join("signals.json"));

    let info_cwd = summary_json
        .as_ref()
        .and_then(|s| {
            s.get("info")
                .and_then(|i| i.get("cwd"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.is_empty());
    let cwd = if let Some(dir) = info_cwd {
        normalize_cwd(dir)
    } else {
        let git_root = summary_json
            .as_ref()
            .and_then(|s| s.get("git_root_dir").and_then(Value::as_str))
            .filter(|s| !s.is_empty());
        git_root.map_or_else(|| decoded_dir.to_owned(), normalize_cwd)
    };
    if should_skip_cwd(&cwd, postil_dir) {
        return Vec::new();
    }

    let started_at = summary_json
        .as_ref()
        .and_then(|s| s.get("created_at").and_then(Value::as_str))
        .or_else(|| usage_json.get("updatedAt").and_then(Value::as_str))
        .and_then(parse_rfc3339_secs)
        .unwrap_or(fallback_ts);
    let duration = signals_json
        .as_ref()
        .and_then(|s| u64_of(s, "sessionDurationSeconds"))
        .unwrap_or(0);
    let tool_calls = signals_json
        .as_ref()
        .and_then(|s| u64_of(s, "toolCallCount"))
        .unwrap_or(0);
    let session_id = file_stem_id(session_dir, "grok");
    let Some(session_obj) = usage_json.get("session").filter(|v| v.is_object()) else {
        return Vec::new();
    };

    let primary_model = session_obj
        .get("primaryModelId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());
    let mut out = Vec::new();
    if let Some(by_model) = session_obj.get("modelUsage").and_then(Value::as_object) {
        for (model_name, bucket) in by_model {
            if let Some(rec) = grok_model_record(
                &session_id,
                &cwd,
                Some(model_name.as_str()),
                bucket,
                (started_at, 0, 0, true),
            ) {
                out.push(rec);
            }
        }
        if !out.is_empty() {
            let primary_idx = primary_model
                .and_then(|name| out.iter().position(|r| r.model.as_deref() == Some(name)))
                .unwrap_or_else(|| {
                    out.iter()
                        .enumerate()
                        .max_by(|(_, a), (_, b)| {
                            a.tokens
                                .total_tokens
                                .unwrap_or(0)
                                .cmp(&b.tokens.total_tokens.unwrap_or(0))
                                .then_with(|| b.model.cmp(&a.model))
                        })
                        .map_or(0, |(idx, _)| idx)
                });
            let primary = &mut out[primary_idx];
            primary.secondary_model = false;
            primary.ended_at = started_at.saturating_add(duration);
            primary.tool_calls = tool_calls;
        }
    }
    if out.is_empty()
        && let Some(rec) = grok_model_record(
            &session_id,
            &cwd,
            primary_model,
            session_obj,
            (started_at, duration, tool_calls, false),
        )
    {
        out.push(rec);
    }
    out
}

fn grok_model_record(
    session_id: &str,
    cwd: &str,
    model: Option<&str>,
    bucket: &Value,
    (started_at, duration, tool_calls, secondary): (u64, u64, u64, bool),
) -> Option<LedgerRecord> {
    let in_tok = u64_of(bucket, "inputTokens").unwrap_or(0);
    let out_tok = u64_of(bucket, "outputTokens").unwrap_or(0);
    let cache_r = u64_of(bucket, "cachedReadTokens").unwrap_or(0);
    let cache_w = u64_of(bucket, "cacheCreationTokens").unwrap_or(0);
    let thought = u64_of(bucket, "reasoningTokens").unwrap_or(0);
    let total = u64_of(bucket, "totalTokens").unwrap_or_else(|| in_tok.saturating_add(out_tok));
    let cost = bucket
        .get("costUsdTicks")
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .filter(|&ticks| ticks.is_finite() && ticks > 0.0)
        .map(|ticks| usd(ticks / USD_TICKS_PER_DOLLAR));
    if total == 0 && cost.is_none() {
        return None;
    }
    Some(LedgerRecord {
        version: RECORD_VERSION,
        run_id: format!("cli:{session_id}"),
        repo: cwd.to_owned(),
        agent: "Grok".to_owned(),
        model: model.filter(|s| !s.is_empty()).map(str::to_owned),
        origin: RunOrigin::Notes,
        outcome: RunOutcome::Ended,
        started_at,
        ended_at: if secondary {
            started_at
        } else {
            started_at.saturating_add(duration)
        },
        tokens: PromptUsage {
            input_tokens: Some(in_tok),
            output_tokens: Some(out_tok),
            cached_read_tokens: (cache_r > 0).then_some(cache_r),
            cached_write_tokens: (cache_w > 0).then_some(cache_w),
            thought_tokens: (thought > 0).then_some(thought),
            total_tokens: Some(total),
        },
        context_used: None,
        context_size: None,
        cost,
        tool_calls: if secondary { 0 } else { tool_calls },
        secondary_model: secondary,
        whole_process: false,
    })
}

// ---- Antigravity (`~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript.jsonl`)

#[derive(Clone, Default)]
struct AntigravityAccum {
    cwd: String,
    first_ts: Option<u64>,
    last_ts: Option<u64>,
    tool_calls: u64,
    tool_calls_by_model: BTreeMap<String, u64>,
    by_model: BTreeMap<String, PromptUsage>,
}

/// Lightweight typed projection of an Antigravity transcript line: skips large text,
/// thinking blocks, and tool-call arguments without building a `serde_json::Value` tree.
#[derive(serde::Deserialize)]
struct AntigravityLine<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "str_or_none")]
    entry_type: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    content: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    created_at: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    model: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, deserialize_with = "u64_or_none")]
    input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "u64_or_none")]
    cache_read_tokens: Option<u64>,
    #[serde(default, deserialize_with = "u64_or_none")]
    output_tokens: Option<u64>,
    #[serde(default, deserialize_with = "seq_len_or_zero")]
    tool_calls: u64,
}

fn scan_antigravity_brain(
    brain_dir: &Path,
    postil_dir: &Path,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    out: &mut Vec<LedgerRecord>,
) {
    let Ok(conversations) = fs::read_dir(brain_dir) else {
        return;
    };
    for conv in conversations.flatten() {
        if !conv.file_type().is_ok_and(|k| k.is_dir()) {
            continue;
        }
        let conv_dir = conv.path();
        let transcript = conv_dir.join(".system_generated/logs/transcript.jsonl");
        let conv_id = conv.file_name().to_string_lossy().into_owned();
        let session = AntigravitySession {
            id: &conv_id,
            postil_dir,
        };
        let records = cached_resumable(&transcript, prev, next, |fallback_ts, from, keep| {
            parse_antigravity_from(&transcript, &session, fallback_ts, from, keep)
        });
        out.extend_from_slice(&records);
    }
}

struct AntigravitySession<'a> {
    id: &'a str,
    postil_dir: &'a Path,
}

fn parse_antigravity_from(
    path: &Path,
    session: &AntigravitySession<'_>,
    fallback_ts: u64,
    from: Option<Resume<AntigravityAccum>>,
    keep: bool,
) -> (Vec<LedgerRecord>, Option<Resume<AntigravityAccum>>) {
    let (acc, skipped, resume) = read_on(
        path,
        from,
        keep,
        |line, acc, skipped| read_antigravity_line(line, acc, skipped, session.postil_dir),
        antigravity_long_line,
    );
    if skipped || should_skip_cwd(&acc.cwd, session.postil_dir) || acc.by_model.is_empty() {
        return (Vec::new(), resume);
    }
    let started_at = acc.first_ts.unwrap_or(fallback_ts);
    let ended_at = acc.last_ts.unwrap_or(started_at).max(started_at);
    let entries: Vec<(String, PromptUsage)> = acc.by_model.into_iter().collect();
    let primary_idx = entries
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            a.1.total_tokens
                .unwrap_or(0)
                .cmp(&b.1.total_tokens.unwrap_or(0))
                .then_with(|| b.0.cmp(&a.0))
        })
        .map_or(0, |(idx, _)| idx);
    let assigned_tools: u64 = entries
        .iter()
        .map(|(name, _)| acc.tool_calls_by_model.get(name).copied().unwrap_or(0))
        .sum();
    let leftover_tools = acc.tool_calls.saturating_sub(assigned_tools);

    let out = entries
        .into_iter()
        .enumerate()
        .map(|(idx, (model, tokens))| {
            let secondary = idx != primary_idx;
            let model_tools = acc.tool_calls_by_model.get(&model).copied().unwrap_or(0);
            LedgerRecord {
                version: RECORD_VERSION,
                run_id: format!("cli:{}", session.id),
                repo: acc.cwd.clone(),
                agent: "Antigravity".to_owned(),
                model: Some(model),
                origin: RunOrigin::Notes,
                outcome: RunOutcome::Ended,
                started_at,
                ended_at: if secondary { started_at } else { ended_at },
                tokens,
                context_used: None,
                context_size: None,
                cost: None,
                tool_calls: if secondary {
                    model_tools
                } else {
                    model_tools.saturating_add(leftover_tools)
                },
                secondary_model: secondary,
                whole_process: false,
            }
        })
        .collect();
    (out, resume)
}

fn read_antigravity_line(
    line: &[u8],
    acc: &mut AntigravityAccum,
    skipped: &mut bool,
    postil_dir: &Path,
) -> bool {
    let want_cwd = acc.cwd.is_empty();
    let maybe_planner = bytes_contain(line, b"\"PLANNER_RESPONSE\"");
    let maybe_context =
        want_cwd && (bytes_contain(line, b"\"USER_INPUT\"") || bytes_contain(line, b"\"SYSTEM\""));
    if !maybe_planner && !maybe_context {
        return true;
    }
    let Ok(entry) = serde_json::from_slice::<AntigravityLine<'_>>(line) else {
        return true;
    };
    let entry_type = entry.entry_type.as_deref();
    if want_cwd
        && matches!(entry_type, Some("USER_INPUT" | "SYSTEM"))
        && let Some(content) = entry.content.as_deref()
        && let Some(found) = extract_antigravity_workspace(content)
    {
        acc.cwd = normalize_cwd(&found);
        if should_skip_cwd(&acc.cwd, postil_dir) {
            *skipped = true;
            return false;
        }
    }
    if entry_type != Some("PLANNER_RESPONSE") {
        return true;
    }
    if let Some(ts) = entry.created_at.as_deref().and_then(parse_rfc3339_secs) {
        acc.first_ts = Some(acc.first_ts.map_or(ts, |prev| prev.min(ts)));
        acc.last_ts = Some(acc.last_ts.map_or(ts, |prev| prev.max(ts)));
    }
    let model = entry
        .model
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("Default");
    if entry.tool_calls > 0 {
        acc.tool_calls = acc.tool_calls.saturating_add(entry.tool_calls);
        let count = acc.tool_calls_by_model.entry(model.to_owned()).or_insert(0);
        *count = count.saturating_add(entry.tool_calls);
    }
    let in_tok = entry.input_tokens.unwrap_or(0);
    let cache_r = entry.cache_read_tokens.unwrap_or(0);
    let out_tok = entry.output_tokens.unwrap_or(0);
    let total = in_tok.saturating_add(out_tok);
    if total == 0 {
        return true;
    }
    let step_usage = PromptUsage {
        input_tokens: Some(in_tok),
        output_tokens: Some(out_tok),
        cached_read_tokens: (cache_r > 0).then_some(cache_r),
        cached_write_tokens: None,
        thought_tokens: None,
        total_tokens: Some(total),
    };
    add_prompt_usage(
        acc.by_model.entry(model.to_owned()).or_default(),
        &step_usage,
    );
    true
}

/// Streams an oversize Antigravity line (> 2 MiB) so giant `PLANNER_RESPONSE` entries still
/// contribute their tokens and tool-call counts without dropping the turn.
fn antigravity_long_line(line: &mut dyn Read) -> Option<Vec<u8>> {
    #[derive(serde::Deserialize)]
    struct Line {
        #[serde(rename = "type", default, deserialize_with = "string_or_none")]
        entry_type: Option<String>,
        #[serde(default, deserialize_with = "string_or_none")]
        created_at: Option<String>,
        #[serde(default, deserialize_with = "string_or_none")]
        model: Option<String>,
        #[serde(default, deserialize_with = "u64_or_none")]
        input_tokens: Option<u64>,
        #[serde(default, deserialize_with = "u64_or_none")]
        cache_read_tokens: Option<u64>,
        #[serde(default, deserialize_with = "u64_or_none")]
        output_tokens: Option<u64>,
        #[serde(default, deserialize_with = "seq_len_or_zero")]
        tool_calls: u64,
    }
    let mut stream = serde_json::Deserializer::from_reader(line);
    let read = <Line as serde::Deserialize>::deserialize(&mut stream).ok()?;
    if read.entry_type.as_deref() != Some("PLANNER_RESPONSE") {
        return None;
    }
    let calls = usize::try_from(read.tool_calls).unwrap_or(usize::MAX);
    serde_json::to_vec(&serde_json::json!({
        "type": read.entry_type,
        "created_at": read.created_at,
        "model": read.model,
        "input_tokens": read.input_tokens,
        "cache_read_tokens": read.cache_read_tokens,
        "output_tokens": read.output_tokens,
        "tool_calls": vec![serde_json::json!(null); calls],
    }))
    .ok()
}

fn extract_antigravity_workspace(content: &str) -> Option<String> {
    if let Some((_, rest)) = content.split_once("Command Working Directory:") {
        let line = rest.lines().next()?.trim();
        if line.starts_with('/') {
            return Some(line.to_owned());
        }
    }
    if let Some((_, rest)) = content.split_once("Active Workspaces:") {
        for line in rest.lines().take(4) {
            if let Some(path) = line.trim().strip_prefix("- ")
                && path.trim().starts_with('/')
            {
                return Some(path.trim().to_owned());
            }
        }
    }
    None
}

// ---- Shared helpers -------------------------------------------------------------------------

#[cfg(test)]
fn for_each_line(path: &Path, mut visit: impl FnMut(&[u8]) -> bool) {
    read_lines(path, 0, |line, _| visit(line), |_| None);
}

/// The lines of the file at `path` from byte `start`, which begins a line: `visit` gets each
/// with whether it is whole (ends in a newline; the last may not yet be). A line of
/// [`MAX_LINE_BYTES`] or more is given to `oversize` unbuffered, as a reader of its bytes
/// (which it need not read to the end), which may make of it a short line holding what is read
/// of it; that goes to `visit` in its place, else it is passed over. Returns the offset after
/// the last whole line read, where a later read can go on; `start` when the file could not be
/// read from there.
fn read_lines(
    path: &Path,
    start: u64,
    mut visit: impl FnMut(&[u8], bool) -> bool,
    mut oversize: impl FnMut(&mut dyn Read) -> Option<Vec<u8>>,
) -> u64 {
    use std::io::{Seek, SeekFrom};
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) => {
            // Gone since it was listed is no failure: there is nothing to count.
            if error.kind() != std::io::ErrorKind::NotFound {
                READ_FAILED.set(true);
            }
            return start;
        }
    };
    let Ok(meta) = file.metadata() else {
        READ_FAILED.set(true);
        return start;
    };
    if !meta.is_file() {
        return start;
    }
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        READ_FAILED.set(true);
        return start;
    }
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    // The offset after the last whole line read.
    let mut whole = start;
    loop {
        line.clear();
        let read = match (&mut reader)
            .take(MAX_LINE_BYTES as u64)
            .read_until(b'\n', &mut line)
        {
            Ok(0) => break,
            Ok(read) => read,
            Err(_) => {
                READ_FAILED.set(true);
                break;
            }
        };
        let ends = line.last() == Some(&b'\n');
        if line.len() == MAX_LINE_BYTES && !ends {
            // Too long to hold: read where it stands, then passed over to its end. One cut
            // short at the end of the file is not whole yet, and is left for a later read.
            let short = {
                let mut rest = line.as_slice().chain(UntilNewline(&mut reader));
                oversize(&mut rest)
            };
            let Ok(ended) = skip_line(&mut reader) else {
                READ_FAILED.set(true);
                break;
            };
            if ended {
                let Ok(at) = reader.stream_position() else {
                    READ_FAILED.set(true);
                    break;
                };
                whole = at;
            }
            if let Some(short) = short
                && !visit(&short, ended)
            {
                break;
            }
            continue;
        }
        if ends {
            whole += read as u64;
        }
        if !visit(&line, ends) {
            break;
        }
        // Release peak line buffer capacity after giant transcript entries so the scanner stays
        // light.
        if line.capacity() > 64 * 1024 {
            line.shrink_to(64 * 1024);
        }
    }
    whole
}

/// The rest of the line `0` is in, without its newline, which it leaves to be read: a reader
/// that stops early, at bytes that are not JSON, never takes the next line with it.
struct UntilNewline<'a, R>(&'a mut R);

impl<R: BufRead> Read for UntilNewline<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let buffer = self.0.fill_buf()?;
        let capped = &buffer[..buffer.len().min(out.len())];
        let n = capped
            .iter()
            .position(|&byte| byte == b'\n')
            .unwrap_or(capped.len());
        out[..n].copy_from_slice(&capped[..n]);
        self.0.consume(n);
        Ok(n)
    }
}

/// Reads up to and past the next newline. Returns whether there was one: false at the end of
/// the file.
fn skip_line(reader: &mut impl BufRead) -> std::io::Result<bool> {
    loop {
        let buffer = reader.fill_buf()?;
        if buffer.is_empty() {
            return Ok(false);
        }
        if let Some(at) = buffer.iter().position(|&byte| byte == b'\n') {
            reader.consume(at + 1);
            return Ok(true);
        }
        let all = buffer.len();
        reader.consume(all);
    }
}

fn bytes_contain(haystack: &[u8], needle: &[u8]) -> bool {
    let Some(&first) = needle.first() else {
        return true;
    };
    if needle.len() > haystack.len() {
        return false;
    }
    let last_start = haystack.len() - needle.len();
    let mut i = 0;
    while i <= last_start {
        if let Some(rel) = haystack[i..=last_start].iter().position(|&b| b == first) {
            let pos = i + rel;
            if &haystack[pos..pos + needle.len()] == needle {
                return true;
            }
            i = pos + 1;
        } else {
            return false;
        }
    }
    false
}

fn read_small_json(path: &Path) -> Option<Value> {
    // A file that is there but cannot be read is a failure: its session is not cached empty.
    let failed = |error: std::io::Error| {
        if error.kind() != std::io::ErrorKind::NotFound {
            READ_FAILED.set(true);
        }
    };
    let meta = fs::metadata(path).map_err(failed).ok()?;
    if !meta.is_file() || meta.len() > MAX_JSON_FILE_BYTES {
        return None;
    }
    let file = File::open(path).map_err(failed).ok()?;
    if !file.metadata().map_err(failed).ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_JSON_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(failed)
        .ok()?;
    if bytes.len() as u64 > MAX_JSON_FILE_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn u64_of(obj: &Value, key: &str) -> Option<u64> {
    obj.get(key)?.as_u64()
}

fn add_prompt_usage(acc: &mut PromptUsage, step: &PromptUsage) {
    let sum = |target: &mut Option<u64>, add: Option<u64>| {
        if let Some(n) = add.filter(|&n| n > 0) {
            *target = Some(target.unwrap_or(0).saturating_add(n));
        }
    };
    sum(&mut acc.input_tokens, step.input_tokens);
    sum(&mut acc.output_tokens, step.output_tokens);
    sum(&mut acc.cached_read_tokens, step.cached_read_tokens);
    sum(&mut acc.cached_write_tokens, step.cached_write_tokens);
    sum(&mut acc.thought_tokens, step.thought_tokens);
    sum(&mut acc.total_tokens, step.total_tokens);
}

fn usd(amount: f64) -> UsageCost {
    UsageCost {
        amount,
        currency: "USD".to_owned(),
    }
}

fn file_stem_id(path: &Path, fallback: &str) -> String {
    path.file_stem()
        .or_else(|| path.file_name())
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn percent_decode_path(encoded: &str) -> String {
    if !encoded.contains('%') {
        return String::new();
    }
    let bytes = encoded.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && idx + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex(bytes[idx + 1]), hex(bytes[idx + 2]))
        {
            out.push((hi << 4) | lo);
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    String::from_utf8(out)
        .ok()
        .filter(|s| s.starts_with('/'))
        .unwrap_or_default()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use crate::usage::ledger::{CostTotal, Range, aggregate};

    /// The state a transcript's read was kept at, read as its parser's.
    fn resume_of<A: 'static>(stamp: &FileStamp) -> Option<&Resume<A>> {
        stamp
            .resume
            .as_deref()
            .and_then(<dyn std::any::Any + Send + Sync>::downcast_ref::<Resume<A>>)
    }

    fn test_session() -> ClaudeSession<'static> {
        ClaudeSession {
            id: "s",
            postil_dir: Path::new("/none"),
        }
    }

    /// A line past [`MAX_LINE_BYTES`] that is not an assistant's message object is passed over
    /// whole and the next is read; a field of another type than the string a line is read for
    /// counts as absent.
    #[test]
    fn a_claude_transcript_skips_an_over_long_line_and_a_field_of_another_type() {
        let dir = TempDir::new("scanner-long-line");
        let path = dir.path().join("s.jsonl");
        let long = format!(
            r#"{{"type":"user","timestamp":"2026-11-26T08:00:00Z","message":"{}"}}"#,
            "x".repeat(MAX_LINE_BYTES)
        );
        let lines = [
            r#"{"type":"user","cwd":5,"timestamp":"2026-11-26T09:00:00Z"}"#,
            &long,
            r#"{"type":"assistant","cwd":"/Users/me/repo","requestId":"r1","timestamp":"2026-11-26T10:00:00Z","message":{"model":"m","usage":{"input_tokens":3,"output_tokens":4}}}"#,
            r#"{"type":7,"timestamp":"2026-11-26T11:00:00Z"}"#,
            "[1, 2]",
            r#"{"type":"assistant","requestId":"r2","timestamp":["no"],"message":{"model":"m","usage":{"input_tokens":5,"output_tokens":6}}}"#,
        ];
        fs::write(&path, lines.join("\n")).unwrap();

        let (records, _) = parse_claude_from(&path, &test_session(), 0, None, false);

        assert_eq!(records.len(), 1, "{records:?}");
        let record = &records[0];
        assert_eq!(
            record.repo, "/Users/me/repo",
            "the first cwd that is a string"
        );
        assert_eq!(record.tokens.total_tokens, Some(18));
        // From 09:00 to 11:00: the over-long line's 08:00 is not read.
        assert_eq!(
            (record.started_at, record.ended_at),
            (1_795_683_600, 1_795_690_800)
        );
    }

    /// An assistant line too long to hold, a tool call writing a large file, still counts its
    /// tokens, its tool calls and its time; the line after it is read.
    #[test]
    fn an_over_long_assistant_line_counts_its_usage_and_tool_calls() {
        let dir = TempDir::new("scanner-long-assistant");
        let path = dir.path().join("s.jsonl");
        let long = format!(
            r#"{{"type":"assistant","cwd":"/Users/me/repo","requestId":"r1","timestamp":"2026-11-26T08:00:00Z","message":{{"id":"m1","model":"m","content":[{{"type":"text","text":"hi"}},{{"type":"tool_use","input":{{"content":"{}"}}}},{{"type":"tool_use","input":{{}}}}],"usage":{{"input_tokens":3,"output_tokens":4}}}}}}"#,
            "x".repeat(MAX_LINE_BYTES * 2)
        );
        let lines = [
            long.as_str(),
            r#"{"type":"assistant","requestId":"r2","timestamp":"2026-11-26T09:00:00Z","message":{"model":"m","usage":{"input_tokens":5,"output_tokens":6}}}"#,
            "",
        ];
        fs::write(&path, lines.join("\n")).unwrap();
        let (records, _) = parse_claude_from(&path, &test_session(), 0, None, false);
        assert_eq!(records.len(), 1, "{records:?}");
        assert_eq!(records[0].tokens.total_tokens, Some(18));
        assert_eq!(records[0].tool_calls, 2);
        assert_eq!(records[0].repo, "/Users/me/repo");
        assert_eq!(
            records[0].started_at, 1_795_680_000,
            "08:00, the long line's"
        );
    }

    /// A transcript that grew is read on from where the last scan stopped: a line half written
    /// then is read once it is whole, and counted once. One replaced is read again whole.
    #[test]
    fn a_postil_session_s_transcript_stays_uncounted_as_it_grows() {
        let dir = TempDir::new("scanner-resume-skip");
        let path = dir.path().join("s.jsonl");
        let postil = dir.path().join(".postil");
        let session = ClaudeSession {
            id: "s",
            postil_dir: &postil,
        };
        let assistant = r#"{"type":"assistant","requestId":"r1","timestamp":"2026-11-26T08:00:00Z","message":{"model":"m","usage":{"input_tokens":3,"output_tokens":1}}}"#;
        let first = format!(
            r#"{{"type":"user","cwd":"{}","timestamp":"2026-11-26T08:00:00Z"}}"#,
            postil.join("worktree").display()
        );
        fs::write(&path, format!("{first}\n{assistant}\n")).unwrap();
        let (prev, mut next) = (HashMap::new(), HashMap::new());
        assert!(cached_claude(&path, &session, false, &prev, &mut next).is_empty());
        assert!(resume_of::<ClaudeAccum>(&next[&path]).is_some_and(|resume| resume.skipped));

        // Lines added hold no cwd of their own: still Postil's session.
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        std::io::Write::write_all(&mut file, format!("{assistant}\n").as_bytes()).unwrap();
        drop(file);
        let prev = std::mem::take(&mut next);
        assert!(cached_claude(&path, &session, false, &prev, &mut next).is_empty());
    }

    #[test]
    fn a_grown_claude_transcript_is_read_on_from_where_it_stopped() {
        let dir = TempDir::new("scanner-resume");
        let path = dir.path().join("s.jsonl");
        let line = |id: &str, hour: u32, input: u32| {
            format!(
                r#"{{"type":"assistant","requestId":"{id}","timestamp":"2026-11-26T{hour:02}:00:00Z","message":{{"model":"m","content":[{{"type":"tool_use"}}],"usage":{{"input_tokens":{input},"output_tokens":1}}}}}}"#
            )
        };
        let first = line("r1", 8, 3);
        let second = line("r2", 9, 5);
        // The second line is being written: no newline yet.
        let (half, rest) = second.split_at(40);
        fs::write(&path, format!("{first}\n{half}")).unwrap();
        let mut prev = HashMap::new();
        let mut next = HashMap::new();
        let scan = |prev: &HashMap<PathBuf, FileStamp>, next: &mut HashMap<PathBuf, FileStamp>| {
            cached_claude(&path, &test_session(), false, prev, next)
        };
        let records = scan(&prev, &mut next);
        assert_eq!(records[0].tokens.total_tokens, Some(4));
        assert_eq!(records[0].tool_calls, 1);
        let resume = resume_of::<ClaudeAccum>(&next[&path]).unwrap();
        assert_eq!(
            resume.offset,
            first.len() as u64 + 1,
            "the end of the whole line"
        );

        // The first line changed in place, at the same length, shows the read went on from
        // where it stopped rather than from the start: the transcript only grows.
        std::mem::swap(&mut prev, &mut next);
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        std::io::Write::write_all(
            &mut file,
            format!("{rest}\n{}\n", line("r3", 10, 7)).as_bytes(),
        )
        .unwrap();
        drop(file);
        let text = fs::read_to_string(&path).unwrap().replacen(
            "\"input_tokens\":3",
            "\"input_tokens\":9",
            1,
        );
        fs::write(&path, text).unwrap();
        let records = scan(&prev, &mut next);
        assert_eq!(
            records[0].tokens.total_tokens,
            Some(4 + 6 + 8),
            "{records:?}"
        );
        assert_eq!(records[0].tool_calls, 3, "the half line counted once");
        assert_eq!(records[0].ended_at, 1_795_687_200, "10:00");

        // Not changed since: the records read are given again, not read anew.
        std::mem::swap(&mut prev, &mut next);
        next.clear();
        let again = scan(&prev, &mut next);
        assert!(Arc::ptr_eq(&records, &again));

        // Replaced by another file (another inode), longer than the read went, it is read
        // whole again.
        std::mem::swap(&mut prev, &mut next);
        next.clear();
        let replacement = dir.path().join("new.jsonl");
        let padding = format!(r#"{{"type":"user","note":"{}"}}"#, "x".repeat(400));
        fs::write(&replacement, format!("{}\n{padding}\n", line("r9", 8, 1))).unwrap();
        fs::rename(&replacement, &path).unwrap();
        let records = scan(&prev, &mut next);
        assert_eq!(records[0].tokens.total_tokens, Some(2));
        assert_eq!(records[0].tool_calls, 1);
    }

    fn seed_claude_and_codex_fixtures(root: &Path) {
        let claude_dir = root.join(".claude/projects/-Users-me-repo");
        fs::create_dir_all(&claude_dir).unwrap();
        fs::write(
            claude_dir.join("sess-cost.jsonl"),
            concat!(
                r#"{"type":"user","cwd":"/Users/me/repo/crates/ui","timestamp":"2026-11-26T10:00:00Z"}"#,
                "\n",
                r#"{"type":"cost-state","startTime":1795687200000,"totalDuration":15000,"modelUsage":{"claude-sonnet-4-6":{"inputTokens":100,"cacheReadInputTokens":400,"cacheCreationInputTokens":50,"outputTokens":80,"thinkingTokens":20,"costUSD":0.05},"claude-haiku-4-5":{"inputTokens":10,"outputTokens":5,"costUSD":0.01}}}"#,
                "\n",
            ),
        )
        .unwrap();
        fs::write(
            claude_dir.join("sess-stream.jsonl"),
            concat!(
                r#"{"type":"assistant","cwd":"/Users/me/repo","requestId":"req_1","timestamp":"2026-11-26T11:00:00Z","message":{"model":"claude-sonnet-4-6","content":[{"type":"thinking"},{"type":"tool_use"}],"usage":{"input_tokens":20,"cache_read_input_tokens":80,"output_tokens":10}}}"#,
                "\n",
                r#"{"type":"assistant","cwd":"/Users/me/repo","requestId":"req_1","timestamp":"2026-11-26T11:00:05Z","message":{"model":"claude-sonnet-4-6","content":[{"type":"text"}],"usage":{"input_tokens":20,"cache_read_input_tokens":80,"output_tokens":30}}}"#,
                "\n",
            ),
        )
        .unwrap();
        // A subagent of `sess-stream`: its requests are in no line of the session's own file.
        let subagents = claude_dir.join("sess-stream/subagents");
        fs::create_dir_all(&subagents).unwrap();
        fs::write(
            subagents.join("agent-a1.jsonl"),
            concat!(
                r#"{"type":"assistant","isSidechain":true,"cwd":"/Users/me/repo","requestId":"req_9","timestamp":"2026-11-26T11:00:03Z","message":{"model":"claude-haiku-4-5","content":[{"type":"tool_use"}],"usage":{"input_tokens":5,"output_tokens":7}}}"#,
                "\n",
            ),
        )
        .unwrap();
        // Beside the transcripts, files that are not `.jsonl` are not read, though they hold
        // what would parse as a request: the counts below would show one.
        let decoy = concat!(
            r#"{"type":"assistant","cwd":"/Users/me/repo","requestId":"req_decoy","timestamp":"2026-11-26T11:00:04Z","message":{"model":"claude-opus-4-1","content":[],"usage":{"input_tokens":100000,"output_tokens":100000}}}"#,
            "\n",
        );
        fs::write(subagents.join("agent-a1.meta.json"), decoy).unwrap();
        fs::write(claude_dir.join("sess-stream.json"), decoy).unwrap();
        // A subagent of `sess-cost`, whose cost-state already counts it: not read again.
        let priced_subagents = claude_dir.join("sess-cost/subagents");
        fs::create_dir_all(&priced_subagents).unwrap();
        fs::write(priced_subagents.join("agent-b1.jsonl"), decoy).unwrap();
        // A cost-state that priced nothing (a cost of 0) still counts its subagents already.
        fs::write(
            claude_dir.join("sess-free.jsonl"),
            r#"{"type":"cost-state","cwd":"/Users/me/repo","startTime":1795687200000,"modelUsage":{"claude-sonnet-4-6":{"inputTokens":1,"outputTokens":1,"costUSD":0}}}"#,
        )
        .unwrap();
        let free_subagents = claude_dir.join("sess-free/subagents");
        fs::create_dir_all(&free_subagents).unwrap();
        fs::write(free_subagents.join("agent-c1.jsonl"), decoy).unwrap();
        let postil_cwd = root.join(".postil/worktrees/R1");
        fs::write(
            claude_dir.join("sess-postil.jsonl"),
            format!(
                r#"{{"type":"cost-state","cwd":"{}","startTime":1795687200000,"modelUsage":{{"sonnet":{{"inputTokens":9999,"outputTokens":9999,"costUSD":9.99}}}}}}"#,
                postil_cwd.display()
            ),
        )
        .unwrap();

        let codex_dir = root.join(".codex/sessions/2026/11/26");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::write(
            codex_dir.join("rollout-1.jsonl"),
            concat!(
                r#"{"timestamp":"2026-11-26T12:00:00Z","type":"session_meta","payload":{"cwd":"/Users/me/repo"}}"#,
                "\n",
                r#"{"timestamp":"2026-11-26T12:00:02Z","type":"turn_context","payload":{"cwd":"/Users/me/repo","model":"gpt-5.3-codex"}}"#,
                "\n",
                r#"{"timestamp":"2026-11-26T12:00:10Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":500,"cached_input_tokens":200,"output_tokens":50,"reasoning_output_tokens":25,"total_tokens":550}}}}"#,
                "\n",
                r#"{"timestamp":"2026-11-26T12:00:20Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":600,"output_tokens":120,"reasoning_output_tokens":40,"total_tokens":1120}}}}"#,
                "\n",
            ),
        )
        .unwrap();
    }

    #[test]
    fn a_refresh_during_a_scan_has_it_go_again_and_a_failed_start_waits_for_nothing() {
        let home = TempDir::new("scanner-again");
        let scanner = SessionScanner::new(Some(home.path().to_owned()));
        lock(&scanner.state).in_flight = true;
        let (_, busy) = scanner.query(QuotaFetch::Cached);
        assert!(busy);
        assert!(
            !lock(&scanner.state).again,
            "a cached read asks for nothing"
        );
        scanner.query(QuotaFetch::Refresh);
        assert!(
            lock(&scanner.state).again,
            "a refresh mid-scan asks for another"
        );

        // The scan sees the request when it ends, scans again, and is over after that.
        scanner.spawn_scan(home.path().to_owned());
        scanner.join_scans();
        let state = lock(&scanner.state);
        assert!(!state.in_flight && !state.again && state.updated.is_some());
    }

    #[test]
    fn scans_claude_codex_grok_and_antigravity_and_skips_postil_worktrees() {
        let home = TempDir::new("cli-scanner-home");
        let root = home.path();
        seed_claude_and_codex_fixtures(root);

        // 3. Grok session with stringified `costUsdTicks` and URL-encoded directory fallback.
        let grok_dir = root.join(".grok/sessions/%2FUsers%2Fme%2Frepo/grok-sess-1");
        fs::create_dir_all(&grok_dir).unwrap();
        fs::write(
            grok_dir.join("signals.json"),
            r#"{"sessionDurationSeconds":22,"toolCallCount":3}"#,
        )
        .unwrap();
        fs::write(
            grok_dir.join("usage.json"),
            r#"{
                "updatedAt": "2026-11-26T13:00:00Z",
                "session": {
                    "primaryModelId": "grok-4-fast",
                    "modelUsage": {
                        "grok-4-fast": {
                            "inputTokens": 2000,
                            "outputTokens": 150,
                            "cachedReadTokens": 1500,
                            "reasoningTokens": 60,
                            "totalTokens": 2150,
                            "costUsdTicks": "400000000"
                        }
                    }
                }
            }"#,
        )
        .unwrap();

        // 4. Antigravity conversation transcript.
        let agy_logs = root.join(".gemini/antigravity-cli/brain/conv-123/.system_generated/logs");
        fs::create_dir_all(&agy_logs).unwrap();
        fs::write(
            agy_logs.join("transcript.jsonl"),
            concat!(
                r#"{"type":"USER_INPUT","content":"Active Workspaces:\n- /Users/me/repo\nCommand Working Directory: /Users/me/repo\n"}"#,
                "\n",
                r#"{"type":"PLANNER_RESPONSE","created_at":"2026-11-26T14:00:00Z","model":"gemini-4-carbon","input_tokens":3000,"cache_read_tokens":2000,"output_tokens":200,"tool_calls":[{"id":"1"},{"id":"2"}]}"#,
                "\n",
                r#"{"type":"PLANNER_RESPONSE","created_at":"2026-11-26T14:00:30Z","model":"gemini-4-carbon","input_tokens":4000,"cache_read_tokens":3500,"output_tokens":300,"tool_calls":[]}"#,
                "\n",
            ),
        )
        .unwrap();

        let scanner = SessionScanner::new(Some(root.to_owned()));
        let (_, busy) = scanner.query(QuotaFetch::Cached);
        assert!(busy);
        scanner.join_scans();
        let (records, busy_after) = scanner.query(QuotaFetch::Cached);
        assert!(!busy_after);

        let now = parse_rfc3339_secs("2026-11-26T15:00:00Z").unwrap();
        let (summary, agents) = aggregate(
            records.iter(),
            Some("/Users/me/repo"),
            Range::Day,
            now,
            true,
        );
        // 3 Claude sessions + 1 Codex + 1 Grok + 1 Antigravity = 6 sessions (not 8: Claude's
        // secondary Haiku bucket and the subagent's transcript do not inflate session count).
        assert_eq!(summary.runs, 6, "{summary:?}");
        assert_eq!(agents["Claude"].totals.runs, 3);
        assert_eq!(agents["Claude"].models.len(), 2);
        // The cost-state sessions, the streamed one, and its subagent's 5 + 7.
        assert_eq!(
            agents["Claude"].totals.total_tokens,
            630 + 15 + 2 + 130 + 12
        );
        assert_eq!(agents["Codex"].totals.total_tokens, 1120);
        assert_eq!(agents["Grok"].totals.total_tokens, 2150);
        assert_eq!(agents["Antigravity"].totals.total_tokens, 7500);
        assert_eq!(agents["Antigravity"].totals.tool_calls, 2);

        let CostTotal::Same(cost) = &summary.cost else {
            panic!("expected USD cost total: {:?}", summary.cost);
        };
        // $0.05 + $0.01 (Claude) + $0.04 (Grok) = $0.10.
        assert!((cost.amount - 0.10).abs() < 1e-9, "{cost:?}");

        assert!(should_skip_cwd(
            "/Volumes/External/.postil/worktrees/repo-1/r1",
            &root.join(".postil")
        ));
        assert!(should_skip_cwd(
            "/private/tmp/postil-quota",
            &root.join(".postil")
        ));
        assert!(!should_skip_cwd("/Users/me/repo", &root.join(".postil")));
    }

    #[test]
    fn a_grok_session_is_parsed_again_when_its_signals_or_summary_appear() {
        let home = TempDir::new("cli-scanner-grok-companions");
        let session = home
            .path()
            .join(".grok/sessions/%2FUsers%2Fme%2Frepo/grok-sess-2");
        fs::create_dir_all(&session).unwrap();
        fs::write(
            session.join("usage.json"),
            r#"{"session":{"primaryModelId":"grok-4","totalTokens":10}}"#,
        )
        .unwrap();
        let mut cache = HashMap::new();
        let tool_calls = |cache: &mut HashMap<PathBuf, FileStamp>| -> Vec<(u64, String)> {
            scan_home(home.path(), cache)
                .into_iter()
                .map(|record| (record.tool_calls, record.repo))
                .collect()
        };
        assert_eq!(tool_calls(&mut cache), [(0, "/Users/me/repo".to_owned())]);

        // Written as the session ends, with usage.json unchanged: the record is read again.
        fs::write(session.join("signals.json"), r#"{"toolCallCount":3}"#).unwrap();
        assert_eq!(tool_calls(&mut cache), [(3, "/Users/me/repo".to_owned())]);
        fs::write(
            session.join("summary.json"),
            r#"{"info":{"cwd":"/Users/me/other"}}"#,
        )
        .unwrap();
        assert_eq!(tool_calls(&mut cache), [(3, "/Users/me/other".to_owned())]);
    }

    #[test]
    fn a_codex_transcript_counts_tool_calls_and_its_last_token_count_from_line_heads() {
        let dir = TempDir::new("cli-scanner-codex-heads");
        let file = dir.path().join("rollout-2.jsonl");
        fs::write(
            &file,
            concat!(
                r#"{"timestamp":"2026-11-26T12:00:00Z","type":"session_meta","payload":{"cwd":"/Users/me/repo","model":"gpt-5"}}"#,
                "\n",
                r#"{"timestamp":"2026-11-26T12:00:01Z","type":"response_item","payload":{"type":"function_call","arguments":"{\"cmd\":[\"ls\"]}"}}"#,
                "\n",
                r#"{"timestamp":"2026-11-26T12:00:02Z","type":"response_item","payload":{"output":{"text":"x"},"type":"function_call_output"}}"#,
                "\n",
                r#"{"timestamp":"2026-11-26T12:00:03Z","type":"response_item","payload":{"output":[1,2],"type":"custom_tool_call"}}"#,
                "\n",
                // A payload that is not an object, and a kind that is not a string: their
                // times count, nothing else.
                r#"{"timestamp":"2026-11-26T12:00:04Z","type":"response_item","payload":["function_call"]}"#,
                "\n",
                r#"{"timestamp":"2026-11-26T12:00:05Z","type":7,"payload":{"type":"function_call"}}"#,
                "\n",
                r#"{"timestamp":"2026-11-26T12:00:06Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":9,"output_tokens":1,"total_tokens":10}}}}"#,
                "\n",
            ),
        )
        .unwrap();
        let (records, _) = parse_codex_from(&file, &dir.path().join(".postil"), 0, None, false);
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.tool_calls, 2);
        assert_eq!(record.tokens.total_tokens, Some(10));
        assert_eq!(record.model.as_deref(), Some("gpt-5"));
        assert_eq!(record.ended_at - record.started_at, 6);
    }

    /// A grown Codex transcript is read on from where the last scan stopped, with the cwd, the
    /// model and the running token count its earlier lines set: its record is a whole read's.
    /// One cut shorter than the read went is read whole again.
    #[test]
    fn a_grown_codex_transcript_is_read_on_with_what_its_early_lines_set() {
        let dir = TempDir::new("cli-scanner-codex-resume");
        let path = dir.path().join("rollout-3.jsonl");
        let postil = dir.path().join(".postil");
        let tokens = |second: u32, total: u32| {
            format!(
                r#"{{"timestamp":"2026-11-26T12:00:{second:02}Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{total},"output_tokens":0,"total_tokens":{total}}}}}}}}}"#
            )
        };
        let call = |second: u32| {
            format!(
                r#"{{"timestamp":"2026-11-26T12:00:{second:02}Z","type":"response_item","payload":{{"type":"function_call"}}}}"#
            )
        };
        let head = concat!(
            r#"{"timestamp":"2026-11-26T12:00:00Z","type":"session_meta","payload":{"cwd":"/Users/me/repo"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-26T12:00:00Z","type":"turn_context","payload":{"model":"gpt-5.3-codex"}}"#,
            "\n",
        );
        let first = format!("{head}{}\n{}\n", call(1), tokens(2, 100));
        // The next token count is being written: no newline yet.
        let second = tokens(4, 250);
        let (half, rest) = second.split_at(30);
        fs::write(&path, format!("{first}{half}")).unwrap();
        let scan = |prev: &HashMap<PathBuf, FileStamp>, next: &mut HashMap<PathBuf, FileStamp>| {
            cached_resumable(&path, prev, next, |fallback_ts, from, keep| {
                parse_codex_from(&path, &postil, fallback_ts, from, keep)
            })
        };
        let (mut prev, mut next) = (HashMap::new(), HashMap::new());
        let records = scan(&prev, &mut next);
        assert_eq!(records[0].tokens.total_tokens, Some(100));
        let offset = resume_of::<CodexAccum>(&next[&path]).unwrap().offset;
        assert_eq!(offset, first.len() as u64, "the end of the whole lines");

        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        let more = format!("{rest}\n{}\n{}\n", call(5), tokens(6, 400));
        std::io::Write::write_all(&mut file, more.as_bytes()).unwrap();
        drop(file);
        let (whole, _) = parse_codex_from(&path, &postil, 0, None, false);
        // The model changed in place, at the same length, shows the read went on from where it
        // stopped rather than from the start: the transcript only grows.
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, text.replacen("gpt-5.3", "gpt-5.9", 1)).unwrap();
        std::mem::swap(&mut prev, &mut next);
        let records = scan(&prev, &mut next);
        assert_eq!(format!("{records:?}"), format!("{whole:?}"));
        let record = &records[0];
        assert_eq!(
            record.tokens.total_tokens,
            Some(400),
            "the last running total"
        );
        assert_eq!(record.tool_calls, 2);
        assert_eq!(record.model.as_deref(), Some("gpt-5.3-codex"));
        assert_eq!(record.repo, "/Users/me/repo");
        assert_eq!(record.ended_at - record.started_at, 6);

        // Cut shorter than the read went, in place: read whole again.
        std::mem::swap(&mut prev, &mut next);
        next.clear();
        fs::write(&path, format!("{head}{}\n", tokens(9, 7))).unwrap();
        let records = scan(&prev, &mut next);
        assert_eq!(records[0].tokens.total_tokens, Some(7));
        assert_eq!(records[0].tool_calls, 0);
    }

    #[test]
    fn records_from_a_read_that_failed_are_used_but_not_kept() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::new("cli-scanner-read-failed");
        let file = dir.path().join("a.jsonl");
        fs::write(&file, "{}\n").unwrap();
        let prev = HashMap::new();
        let mut next = HashMap::new();
        let records = cached_or_parse(&file, &[], &prev, &mut next, |_| {
            READ_FAILED.set(true);
            Vec::new()
        });
        assert_eq!(records.len(), 0);
        assert!(next.is_empty(), "a failed read was cached");
        assert!(!READ_FAILED.get(), "the flag is left for the next file");

        cached_or_parse(&file, &[], &prev, &mut next, |_| Vec::new());
        assert!(next.contains_key(&file));

        // A file that cannot be opened is a failed read; one gone since it was listed is not.
        fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
        for_each_line(&file, |_| true);
        assert!(READ_FAILED.replace(false));
        for_each_line(&dir.path().join("gone.jsonl"), |_| true);
        assert!(!READ_FAILED.get());

        // So for a session's small JSON files (Grok's `usage.json`, say).
        let json = dir.path().join("usage.json");
        fs::write(&json, "{}").unwrap();
        assert_eq!(read_small_json(&json), Some(serde_json::json!({})));
        assert!(!READ_FAILED.get());
        fs::set_permissions(&json, fs::Permissions::from_mode(0o000)).unwrap();
        assert_eq!(read_small_json(&json), None);
        assert!(READ_FAILED.replace(false));
        assert_eq!(read_small_json(&dir.path().join("gone.json")), None);
        assert!(!READ_FAILED.get());
    }

    #[test]
    fn disarmed_scan_ended_guard_never_clears_a_newer_scan_while_armed_recovers_unwind() {
        let shared = Mutex::new(ScanState::default());
        {
            let mut guard = ScanEnded::new(&shared);
            {
                let mut state = lock(&shared);
                state.in_flight = true;
                state.again = true;
            }
            // Normal exit path clears `in_flight` and disarms before releasing the mutex; a
            // newer scan that immediately sets `in_flight = true` must stay untouched when
            // `guard` drops.
            guard.disarm();
        }
        {
            let state = lock(&shared);
            assert!(state.in_flight, "disarmed guard cleared newer scan");
            assert!(state.again, "disarmed guard cleared newer again flag");
        }
        // An armed guard (as on unwind) clears `in_flight` and `again` without poisoning `updated`.
        {
            let _armed = ScanEnded::new(&shared);
        }
        let state = lock(&shared);
        assert!(!state.in_flight);
        assert!(!state.again);
        assert!(state.updated.is_none());
    }

    #[test]
    fn claude_line_preserves_usage_with_malformed_content_and_skips_user_message() {
        let postil_dir = Path::new("/tmp/postil-test-dir");
        let mut acc = ClaudeAccum::default();
        let mut skipped = false;
        // A user line with a deeply nested non-assistant payload must not affect usage.
        let user_line = br#"{"type":"user","cwd":"/tmp/work","timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":[{"type":"tool_result","content":"huge text"}]}}"#;
        assert!(read_claude_line(
            user_line,
            &mut acc,
            &mut skipped,
            postil_dir
        ));
        assert!(!skipped);
        assert_eq!(acc.tool_calls, 0);
        // Assistant message whose `content` is an object instead of an array still keeps usage.
        let obj_content = br#"{"type":"assistant","requestId":"req-1","message":{"model":"claude-sonnet-4-6","content":{"unexpected":true},"usage":{"input_tokens":100,"output_tokens":25}}}"#;
        assert!(read_claude_line(
            obj_content,
            &mut acc,
            &mut skipped,
            postil_dir
        ));
        assert_eq!(acc.requests.len(), 1);
        assert_eq!(acc.tool_calls, 0);
        // Assistant message whose `content` array mixes strings, nulls, and valid tool_use blocks
        // keeps usage and counts only the valid tool_use blocks.
        let mixed_content = br#"{"type":"assistant","requestId":"req-2","message":{"model":"claude-sonnet-4-6","content":["str",null,42,{"type":123},{"type":"tool_use","input":{"a":1}},{"type":"text","text":"ok"}],"usage":{"input_tokens":200,"output_tokens":50}}}"#;
        assert!(read_claude_line(
            mixed_content,
            &mut acc,
            &mut skipped,
            postil_dir
        ));
        assert_eq!(acc.requests.len(), 2);
        assert_eq!(acc.tool_calls, 1);
    }
}
