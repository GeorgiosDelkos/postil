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

use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
#[cfg(test)]
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::acp::{PromptUsage, UsageCost};
use crate::files::{Stored, load_versioned, save_json_relaxed};
use crate::sync::lock;
use crate::usage::hex_nibble;
use crate::usage::ledger::{LedgerRecord, strip_macos_private};
use crate::usage::quota::QuotaFetch;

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
    /// True when `usage-scan-cache.json` on disk was written by a newer Postil build and must
    /// not be overwritten.
    newer_cache_file: bool,
}

impl Default for ScanState {
    fn default() -> Self {
        Self {
            in_flight: false,
            again: false,
            updated: None,
            records: Arc::new(Vec::new()),
            cache: HashMap::new(),
            newer_cache_file: false,
        }
    }
}

/// Persisted cache version for `<config>/usage-scan-cache.json`.
/// Bumped to 2 so entries also store `secondaryModel` and `wholeProcess` flags that
/// `LedgerRecord` omits from `usage.jsonl`.
const SCAN_CACHE_VERSION: u32 = 2;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DiskScanCache {
    version: u32,
    entries: Vec<DiskFileStamp>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskCachedRecord {
    #[serde(flatten)]
    record: LedgerRecord,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    secondary_model: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    whole_process: bool,
}

impl From<&LedgerRecord> for DiskCachedRecord {
    fn from(record: &LedgerRecord) -> Self {
        Self {
            record: record.clone(),
            secondary_model: record.secondary_model,
            whole_process: record.whole_process,
        }
    }
}

impl From<DiskCachedRecord> for LedgerRecord {
    fn from(cached: DiskCachedRecord) -> Self {
        let mut record = cached.record;
        record.secondary_model = cached.secondary_model;
        record.whole_process = cached.whole_process;

        record
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskFileStamp {
    path: PathBuf,
    modified_secs: Option<u64>,
    modified_nanos: Option<u32>,
    len: u64,
    #[serde(default)]
    companions: Vec<Option<DiskCompanionStamp>>,
    records: Vec<DiskCachedRecord>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskCompanionStamp {
    modified_secs: Option<u64>,
    modified_nanos: Option<u32>,
    len: u64,
}

fn system_time_to_parts(time: Option<SystemTime>) -> (Option<u64>, Option<u32>) {
    time.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or((None, None), |d| {
            (Some(d.as_secs()), Some(d.subsec_nanos()))
        })
}

fn parts_to_system_time(secs: Option<u64>, nanos: Option<u32>) -> Option<SystemTime> {
    let nanos = nanos.unwrap_or(0);
    if nanos >= 1_000_000_000 {
        return None;
    }
    UNIX_EPOCH.checked_add(Duration::new(secs?, nanos))
}

fn load_disk_scan_cache(path: &Path) -> (HashMap<PathBuf, FileStamp>, Vec<LedgerRecord>, bool) {
    let stored = match load_versioned::<DiskScanCache>(path, SCAN_CACHE_VERSION) {
        Stored::Current(stored) => stored,
        Stored::Newer => return (HashMap::new(), Vec::new(), true),
        Stored::Nothing => return (HashMap::new(), Vec::new(), false),
    };
    let mut cache = HashMap::with_capacity(stored.entries.len());
    let mut records = Vec::new();
    for entry in stored.entries {
        let companions = entry
            .companions
            .into_iter()
            .map(|c| {
                c.map(|stamp| {
                    (
                        parts_to_system_time(stamp.modified_secs, stamp.modified_nanos),
                        stamp.len,
                    )
                })
            })
            .collect();
        let entry_records: Vec<LedgerRecord> =
            entry.records.into_iter().map(LedgerRecord::from).collect();
        records.extend(entry_records.iter().cloned());
        cache.insert(
            entry.path,
            FileStamp {
                modified: parts_to_system_time(entry.modified_secs, entry.modified_nanos),
                len: entry.len,
                companions,
                records: Arc::from(entry_records),
                resume: None,
            },
        );
    }

    (cache, records, false)
}

fn save_disk_scan_cache(path: &Path, cache: &HashMap<PathBuf, FileStamp>) {
    let entries = cache
        .iter()
        .map(|(file_path, stamp)| {
            let (modified_secs, modified_nanos) = system_time_to_parts(stamp.modified);
            let companions = stamp
                .companions
                .iter()
                .map(|c| {
                    c.map(|(mtime, len)| {
                        let (ms, mn) = system_time_to_parts(mtime);
                        DiskCompanionStamp {
                            modified_secs: ms,
                            modified_nanos: mn,
                            len,
                        }
                    })
                })
                .collect();
            DiskFileStamp {
                path: file_path.clone(),
                modified_secs,
                modified_nanos,
                len: stamp.len,
                companions,
                records: stamp.records.iter().map(DiskCachedRecord::from).collect(),
            }
        })
        .collect();
    let payload = DiskScanCache {
        version: SCAN_CACHE_VERSION,
        entries,
    };
    drop(save_json_relaxed(path, &payload));
}

/// Caches and refreshes local CLI session usage records in the background.
pub(crate) struct SessionScanner {
    home: Option<PathBuf>,
    cache_file: Option<PathBuf>,
    state: Arc<Mutex<ScanState>>,
    #[cfg(test)]
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl SessionScanner {
    /// A disabled scanner that performs no disk I/O (used in benchmarks and unit tests that do
    /// not supply an isolated home directory).
    pub(crate) fn disabled() -> Self {
        Self::with_cache(None, None)
    }

    /// A scanner rooted at `home` (`$HOME`) with no disk cache, or disabled when `None`.
    #[cfg(test)]
    pub(crate) fn new(home: Option<PathBuf>) -> Self {
        Self::with_cache(home, None)
    }

    /// A scanner rooted at `home` (`$HOME`) backed by a persistent stamp cache at `cache_file`,
    /// avoiding cold-start re-parsing of historical session transcripts across restarts.
    pub(crate) fn with_cache(home: Option<PathBuf>, cache_file: Option<PathBuf>) -> Self {
        let (cache, records, newer_cache_file) = match (&home, &cache_file) {
            (Some(_), Some(file)) => load_disk_scan_cache(file),
            _ => (HashMap::new(), Vec::new(), false),
        };
        Self {
            home,
            cache_file,
            state: Arc::new(Mutex::new(ScanState {
                records: Arc::new(records),
                cache,
                newer_cache_file,
                ..ScanState::default()
            })),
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
        let cache_file = self.cache_file.clone();
        let spawned = std::thread::Builder::new()
            .name("usage-session-scan".to_owned())
            .spawn(move || {
                // Ends the scan even when a parser panics (in a debug build and the tests: a
                // release build aborts), so the next query starts another.
                let mut ended = ScanEnded::new(&shared);
                let (mut cache, newer_cache_file) = {
                    let mut guard = lock(&shared);
                    (std::mem::take(&mut guard.cache), guard.newer_cache_file)
                };
                loop {
                    let scanned = scan_home(&home, &mut cache);
                    if !newer_cache_file && let Some(ref file) = cache_file {
                        save_disk_scan_cache(file, &cache);
                    }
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

/// Scans one agent's sessions directory: the directory, `~/.postil`, the last scan's stamps,
/// this scan's, and the records found.
type ScanDir = fn(
    &Path,
    &Path,
    &HashMap<PathBuf, FileStamp>,
    &mut HashMap<PathBuf, FileStamp>,
    &mut Vec<LedgerRecord>,
);

fn scan_home(home: &Path, cache: &mut HashMap<PathBuf, FileStamp>) -> Vec<LedgerRecord> {
    let postil_dir = PathBuf::from(normalize_cwd(&home.join(".postil").to_string_lossy()));
    let prev: &HashMap<PathBuf, FileStamp> = cache;
    let claude_dir = home.join(".claude/projects");
    let codex_dir = home.join(".codex/sessions");
    let grok_dir = home.join(".grok/sessions");
    let agy_dir = home.join(".gemini/antigravity-cli/brain");

    // One agent's sessions under `dir`: the stamps of the files read, and their records.
    let run = |scan: ScanDir, dir: &Path| {
        let mut next = HashMap::new();
        let mut out = Vec::new();
        scan(dir, &postil_dir, prev, &mut next, &mut out);

        (next, out)
    };
    let (claude, codex, grok, agy) = std::thread::scope(|scope| {
        let h_claude = scope.spawn(|| run(scan_claude_projects, &claude_dir));
        let h_codex = scope.spawn(|| run(scan_codex_dir, &codex_dir));
        let h_grok = scope.spawn(|| run(scan_grok_projects, &grok_dir));
        let agy = run(scan_antigravity_brain, &agy_dir);

        (
            h_claude.join().expect("claude scanner does not panic"),
            h_codex.join().expect("codex scanner does not panic"),
            h_grok.join().expect("grok scanner does not panic"),
            agy,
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
    /// cleared it: set by [`read_lines`] and [`read_small_json`], so a parse need not pass it back.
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
    // The state before the line that is not whole yet: only the last can be. Copied only when
    // it is kept.
    let mut before_partial: Option<A> = None;
    let offset = read_lines(
        path,
        start,
        |line, whole| {
            if keep && !whole {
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
        .is_some_and(|name| {
            name == "postil-models"
                || name.starts_with("postil-models-")
                || name == "postil-quota"
                || name.starts_with("postil-quota-")
        })
}

mod parsers;
#[cfg(test)]
use parsers::{ClaudeAccum, CodexAccum, parse_codex_from, read_claude_line};
use parsers::{
    parse_claude_from, scan_antigravity_brain, scan_claude_projects, scan_codex_dir,
    scan_grok_projects,
};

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
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[idx + 1]), hex_nibble(bytes[idx + 2]))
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

#[cfg(test)]
mod tests;
