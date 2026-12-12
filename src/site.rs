//! The API the page calls: [`Site`], which answers each request on the `postil://` scheme
//! with the page's own files or JSON, and the request and reply types of its routes.
//!
//! Three parts are files of their own: `http.rs` holds the page's files, the replies and the
//! reading of a request, which know no route; `hub_routes.rs` the routes of the Hub, the lanes
//! and a pull request's review; `autopilot.rs` what Autopilot launches.
//!
//! `shell.rs` owns the window and hands every request to one of the page workers that share
//! the `Site` (`spawn_site_worker`); this module never touches the window.

mod autopilot;
mod http;
mod hub_routes;
mod plan_routes;

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use wry::http::{Method, Request, StatusCode};

pub(crate) use self::http::{Reply, page_asset, reply};
use self::http::{
    again, bad_request, json_or_error, not_allowed, not_found, on, parse_body, query_param,
    query_value, to_json,
};
use self::hub_routes::triages_with_memory;
use crate::agents::{self, BUILT_IN, Scanner};
use crate::analysis::{self, AnalysisJob, AnalyzeRequest, UpdateRequest, Verdict};
use crate::autopilot::AutopilotManager;
use crate::definitions::Definitions;
use crate::error::{Error, Result, error_chain};
use crate::files::config_dir;
use crate::folders::{self, SaveFolders};
use crate::highlight::{self, HighlightedLines, Highlighter};
use crate::hub::HubManager;
use crate::layout::{self, Layout, RawLayout};
use crate::memory::{self, BackendInfo, Memory, MemoryId, RememberRequest, UpgradeS3Request};
use crate::models::{ModelProber, ModelReport};
use crate::notes::{self, NewNote, Review};
use crate::plans::PlanManager;
use crate::recent;
use crate::repo::{FileStamp, Repo};
use crate::run::{Ending, Runner, Signals, StartedUpdate};
use crate::settings::{self, AgentSlot, CustomAgent, RawSettings, Settings, TeamMemory};
use crate::sync::lock;
use crate::usage::{
    ledger::{self, AgentActivity, Range, Scope, Totals},
    now_secs,
    quota::{QuotaFetch, QuotaPoller, QuotaReport, QuotaStatus},
    scanner::SessionScanner,
};

/// The settings' file name in the configuration directory.
const SETTINGS_FILE: &str = "settings.json";

/// The site the page talks to, with the start-up project open (see [`startup_repo`]), and
/// the settings the window starts with.
pub(crate) fn start_site(
    dir: Option<&Path>,
    bench: Option<&str>,
    signals: Signals,
) -> Result<(Site, Settings)> {
    // Without a configuration directory the recent list and the settings are off, which the
    // page says: both are conveniences, so they never stop the app from starting.
    let config = config_dir().ok();
    let settings = config.as_ref().map_or_else(Settings::default, |dir| {
        settings::load(&dir.join(SETTINGS_FILE)).settings
    });
    // A benchmark measures the window, so it does not spend a core asking the login shell.
    let agents = match bench {
        Some(_) => Scanner::new(OsString::new),
        None => Scanner::new(agents::search_path),
    };
    let user_home = std::env::var_os("HOME")
        // An empty HOME would put the worktrees in the current folder.
        .filter(|home| !home.is_empty())
        .map(PathBuf::from);
    let home = user_home.as_deref().map(|dir| dir.join(".postil"));
    let sessions = match bench {
        Some(_) => SessionScanner::disabled(),
        None => SessionScanner::new(user_home),
    };
    let site = Site::new(config.as_deref(), home.as_deref(), bench, agents, signals)
        .with_session_scanner(sessions);
    if let Some(repo) = startup_repo(dir, &settings, site.recent_file.as_deref())? {
        site.open_with_settings(repo, LiveRun::Stop, Some(&settings))?;
    }
    // A benchmark of a file that cannot be read would time an empty pane and report it as a
    // result. Fail here instead, before the window opens.
    if let Some(file) = bench {
        site.repo()?.read(file)?;
    }
    Ok((site, settings))
}

/// The project to open at start: the one containing `dir` when given, else the most recent
/// project when the settings ask for it and it still opens, else none (the welcome screen).
///
/// # Errors
///
/// As [`Repo::open`], for `dir` only: a recent project that no longer opens is skipped, and
/// the welcome screen lists it as missing.
fn startup_repo(
    dir: Option<&Path>,
    settings: &Settings,
    recent_file: Option<&Path>,
) -> Result<Option<Repo>> {
    if let Some(dir) = dir {
        return Repo::open(dir).map(Some);
    }
    if !settings.reopen_last_project() {
        return Ok(None);
    }
    let recent = recent_file.map_or_else(Vec::new, recent::list);
    let last = recent.first();
    Ok(last.and_then(|root| Repo::open(Path::new(root)).ok()))
}

/// How many projects the background pool keeps before it closes an idle one to make room.
/// Busy projects are never closed for room: the pool grows past this instead, since closing
/// one would kill the user's live runs.
const BACKGROUND_POOL: usize = 8;

/// Takes the least recently used idle project out of a full background pool, sealed against new
/// runs ([`Runner::seal_if_idle`]), for the caller to close once the pool's lock is released.
/// `None` when there is room, or when every project in it is busy.
fn evict_idle_when_full(bg: &mut std::collections::HashMap<PathBuf, Project>) -> Option<Project> {
    // A pipeline waiting at its gate is no run, but it keeps its project: closed, the gate
    // would leave Autopilot's count, and a second pipeline could start in that repository.
    evict_when_full(
        bg,
        |project| project.used,
        |project| project.runner.seal_if_idle(),
    )
}

/// [`evict_idle_when_full`] over any pool: once the pool holds [`BACKGROUND_POOL`] or more,
/// takes out the entry `used` says was used longest ago of those `idle` accepts. `idle` is
/// asked in that order and no further than its first yes, as it may seal what it accepts.
fn evict_when_full<T>(
    pool: &mut std::collections::HashMap<PathBuf, T>,
    used: impl Fn(&T) -> u64,
    mut idle: impl FnMut(&T) -> bool,
) -> Option<T> {
    if pool.len() < BACKGROUND_POOL {
        return None;
    }
    let mut order: Vec<(&PathBuf, &T)> = pool.iter().collect();
    order.sort_by_key(|(_, entry)| used(entry));
    let key = order
        .into_iter()
        .find(|(_, entry)| idle(entry))
        .map(|(key, _)| key.clone())?;
    pool.remove(&key)
}

/// Cached live daily quote (or negative offline cooldown) for the Welcome screen.
struct DailyQuoteCache {
    day: u64,
    entry: Option<(String, String)>,
    failed_at: Option<std::time::Instant>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WelcomeQuoteView {
    quote: Option<String>,
    author: Option<String>,
    live: bool,
    user_name: Option<String>,
}

/// One item in `ZenQuotes`' JSON array (`[{"q": "...", "a": "..."}]`).
#[derive(Deserialize)]
struct ZenQuoteEntry {
    q: String,
    a: String,
}

/// Parses the first usable quote from a `ZenQuotes` JSON reply, rejecting rate-limit stubs.
fn parse_zen_quote(bytes: &[u8]) -> Option<(String, String)> {
    let entries: Vec<ZenQuoteEntry> = serde_json::from_slice(bytes).ok()?;
    for entry in entries {
        let quote = entry.q.trim();
        let author = entry.a.trim();
        if quote.is_empty()
            || author.is_empty()
            || author.eq_ignore_ascii_case("zenquotes.io")
            || quote.contains("Too many requests")
        {
            continue;
        }
        return Some((quote.to_owned(), author.to_owned()));
    }
    None
}

/// Resolves the user's first name for the Welcome greeting from `git config --global user.name`
/// or `$USER`, returning `None` when neither yields a readable name.
fn resolve_user_first_name() -> Option<String> {
    if let Ok(output) = std::process::Command::new("git")
        .args(["config", "--global", "user.name"])
        .output()
        && output.status.success()
    {
        let full = String::from_utf8_lossy(&output.stdout);
        if let Some(first) = full.split_whitespace().next()
            && !first.is_empty()
        {
            return Some(first.to_owned());
        }
    }
    let raw = std::env::var("USER").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    Some(format!("{}{}", first.to_uppercase(), chars.as_str()))
}

fn fetch_live_quote(fresh: bool) -> Option<(String, String)> {
    let url = if fresh {
        "https://zenquotes.io/api/random"
    } else {
        "https://zenquotes.io/api/today"
    };
    let output = std::process::Command::new("/usr/bin/curl")
        .args([
            "--disable",
            "-sS",
            "--max-time",
            "3",
            "--max-filesize",
            "65536",
            url,
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_zen_quote(&output.stdout)
}

fn current_utc_day() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() / 86_400)
}

/// Everything the page can ask for.
///
/// Shared across the request worker pool (`spawn_site_worker`), so the open project sits behind
/// an `RwLock`: read-only routes take a brief read lock to clone `Arc` handles, while project
/// open/close takes the write lock.
///
/// A poisoned lock of one of the site's mutexes, or of a [`Project`]'s, is taken as it is: each
/// holds a cache or a pool that is replaced or changed in one step, so a panic under the lock
/// leaves nothing half-written.
pub(crate) struct Site {
    /// The open project, if any.
    project: RwLock<Option<Project>>,
    /// Projects kept alive in the background: ones switched away from with `keepBackground:
    /// true` so their live runs and pipelines continue, or with a pipeline waiting at its Plan
    /// Gate, and ones Autopilot runs in without opening them. Bounded by [`BACKGROUND_POOL`],
    /// save for busy projects.
    background_projects: Mutex<std::collections::HashMap<PathBuf, Project>>,
    /// Serializes every change to `project` and `background_projects` (`open_with_settings`
    /// and `runner_for_repo`), so slow project setup runs outside `project.write()` and a
    /// repository never gets two runners.
    open_lock: Mutex<()>,
    /// Counts the background pool's uses, to tell which project was used least recently
    /// ([`Project::used`]).
    pool_uses: AtomicU64,
    /// Serializes `save_settings` and `reset_settings` across the 4-thread worker pool.
    settings_lock: Mutex<()>,
    highlighter: Highlighter,
    /// The file the benchmark opens, when this is a benchmark run.
    bench: Option<String>,
    /// Where the recent projects are listed (`recent.rs`); `None` when the configuration
    /// directory is unknown, which turns the list off. `config_dir` fails only with
    /// `Error::NoHome`, which is the reason `open` gives for a `None` here.
    recent_file: Option<PathBuf>,
    /// Where the settings are kept (`settings.rs`); `None`, for the same reason as
    /// `recent_file`, turns them off: the defaults apply and saving fails.
    settings_file: Option<PathBuf>,
    /// Cached loaded settings keyed by `(modified, len)` so repeated polls skip re-parsing.
    settings_cache: Mutex<Option<SettingsCache>>,
    /// Where the pane widths are kept (`layout.rs`); `None`, for the same reason as
    /// `recent_file`, keeps them in each window only, until it closes.
    layout_file: Option<PathBuf>,
    /// Where completed runs' usage records are appended (`usage/ledger.rs`).
    usage_file: Option<PathBuf>,
    /// Cached parsed records of `usage_file`, keyed by `(modified, len)` so repeated usage
    /// polls do not re-read and re-parse `usage.jsonl`.
    ledger_cache: Mutex<Option<LedgerCache>>,
    /// Cached live daily quote for the Welcome screen (fetched at most once per day).
    quote_cache: Mutex<Option<DailyQuoteCache>>,
    /// Cached user first name for the personal Welcome greeting.
    user_name: std::sync::OnceLock<Option<String>>,
    /// Postil's home folder, `~/.postil`, under which threads' worktrees live (`thread.rs`);
    /// `None` when the home folder is unknown, which refuses every send.
    home: Option<PathBuf>,
    /// Where agents' programs are looked for, found in the background.
    agents: Scanner,
    /// On-demand background probes for live provider quotas (`usage/quota.rs`).
    quotas: QuotaPoller,
    /// Read-only background scanner for local CLI session transcripts (`usage/scanner.rs`).
    sessions: SessionScanner,
    /// On-demand background probes for the models each agent offers (`models.rs`).
    models: ModelProber,
    /// Whether hippius-mem is installed and set up, checked in the background (`memory.rs`).
    memory: Memory,
    /// Multi-repo Agentic Developer Hub (`hub.rs`): monitored repos, GitHub sync, priority triage.
    hub: HubManager,
    /// Persistent Hub Planning Mode sessions (`plans.rs`).
    plans: Arc<PlanManager>,
    /// Guarded multi-repo Autopilot engine & audit trail (`autopilot.rs`).
    autopilot: AutopilotManager,
    /// Serializes `process_autopilot_events` and `drain_pending_autopilot` across the Hub's
    /// sync threads and the page's workers, so the global and per-repo caps cannot be raced.
    /// Held across a launch, which may fetch a pull request with `gh` and open a worktree:
    /// counting and launching must be one step, and a launch is rare. A pause from the page
    /// does not wait for it: each launch reads the pause just before it starts, so one under
    /// way finishes and the rest of its batch is queued. Closing the window does not wait
    /// either ([`Site::shutdown`]), nor does the Hub's scheduler: its drain of the queue
    /// leaves a held lock for its next tick, as its thread also starts the syncs.
    autopilot_lock: Mutex<()>,
    /// Set by [`Site::shutdown`]: the background services then start nothing more.
    closing: AtomicBool,
    /// Tells the page a run changed, or the Hub did. The Hub's manager holds the Hub's, and
    /// each project's runner both.
    signals: Signals,
}

/// Cached parsed `usage.jsonl` records, invalidated when `(modified, len)` changes.
struct LedgerCache {
    modified: Option<SystemTime>,
    /// The file's length when it was last read: unchanged with the same `modified`, nothing
    /// was written since, even when a torn last line keeps `parsed_offset` short of it.
    seen_len: u64,
    parsed_offset: u64,
    dev: u64,
    ino: u64,
    records: Arc<[ledger::LedgerRecord]>,
}

/// Cached `settings.json` load result, invalidated when [`FileStamp`] changes.
struct SettingsCache {
    /// `None` when the file did not exist at the cached check.
    stamp: Option<FileStamp>,
    loaded: settings::Loaded,
}

/// Bounded LRU cache of serialized `GET /api/file` JSON responses for the open project.
const FILE_CACHE_CAP: usize = 24;
/// Maximum total bytes held by [`FileCache`] across all cached entries.
const FILE_CACHE_MAX_BYTES: usize = 32 * 1024 * 1024;
/// Largest single serialized `GET /api/file` response eligible for caching.
const FILE_CACHE_MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Default)]
struct FileCache {
    entries: Vec<CachedFile>,
    total_bytes: usize,
}

#[derive(Debug)]
struct CachedFile {
    path: String,
    stamp: FileStamp,
    json: Arc<[u8]>,
}

impl FileCache {
    fn get(&mut self, path: &str, stamp: FileStamp) -> Option<Arc<[u8]>> {
        let index = self
            .entries
            .iter()
            .position(|entry| entry.path == path && entry.stamp == stamp)?;
        let entry = self.entries.remove(index);
        let json = Arc::clone(&entry.json);
        self.entries.push(entry);
        Some(json)
    }

    fn insert(&mut self, path: String, stamp: FileStamp, json: Arc<[u8]>) {
        if json.len() > FILE_CACHE_MAX_ENTRY_BYTES {
            return;
        }
        if let Some(index) = self.entries.iter().position(|entry| entry.path == path) {
            let old = self.entries.remove(index);
            self.total_bytes = self.total_bytes.saturating_sub(old.json.len());
        }
        while !self.entries.is_empty()
            && (self.entries.len() >= FILE_CACHE_CAP
                || self.total_bytes.saturating_add(json.len()) > FILE_CACHE_MAX_BYTES)
        {
            let evicted = self.entries.remove(0);
            self.total_bytes = self.total_bytes.saturating_sub(evicted.json.len());
        }
        self.total_bytes = self.total_bytes.saturating_add(json.len());
        self.entries.push(CachedFile { path, stamp, json });
    }
}

/// Cached `GET /api/notes` serialized JSON keyed by `review.json` stamp and referenced file stamps.
#[derive(Debug)]
struct NotesCache {
    review_stamp: Option<FileStamp>,
    path_stamps: Vec<(String, PathStamp)>,
    json: Arc<[u8]>,
}

#[derive(Debug, PartialEq, Eq)]
enum PathStamp {
    File(Option<FileStamp>),
    Kind(Option<crate::repo::PathKind>),
}

impl NotesCache {
    fn matches(&self, repo: &Repo) -> bool {
        if FileStamp::at(&repo.review_file()) != self.review_stamp {
            return false;
        }
        self.path_stamps
            .iter()
            .all(|(path, expected)| match expected {
                PathStamp::File(expected_stamp) => {
                    let current = repo.inside(path).ok().and_then(|full| FileStamp::at(&full));
                    current == *expected_stamp
                }
                PathStamp::Kind(expected_kind) => repo.kind(path).ok().flatten() == *expected_kind,
            })
    }

    /// The stamps of the files and paths `review`'s notes are on. Taken before the notes are
    /// placed ([`notes::current_with`]), so a file changed while they are placed fails the
    /// next [`NotesCache::matches`] rather than pinning the reply placed from the older text.
    fn path_stamps(repo: &Repo, review: &notes::Review) -> Vec<(String, PathStamp)> {
        let mut seen_files = std::collections::HashSet::new();
        let mut seen_paths = std::collections::HashSet::new();
        let mut path_stamps = Vec::new();
        for (path, is_line) in review.referenced_targets() {
            if is_line {
                if seen_files.insert(path.to_owned()) {
                    let stamp = repo.inside(path).ok().and_then(|full| FileStamp::at(&full));
                    path_stamps.push((path.to_owned(), PathStamp::File(stamp)));
                }
            } else if seen_paths.insert(path.to_owned()) {
                let kind = repo.kind(path).ok().flatten();
                path_stamps.push((path.to_owned(), PathStamp::Kind(kind)));
            }
        }
        path_stamps
    }
}

/// The open project.
#[derive(Debug)]
struct Project {
    repo: Arc<Repo>,
    /// The project's runs and the agent kept between them.
    runner: Arc<Runner>,
    /// Where each name is defined, indexed lazily on a thread of its own (left uninitialized for
    /// headless Autopilot background runners until the repo is actually opened in the UI).
    definitions: std::sync::OnceLock<Definitions>,
    /// Why the recent projects could not be updated when this project opened, shown under
    /// the branch name. Kept with the project, so every page load of it shows the line.
    warning: Option<String>,
    /// Bounded cache of highlighted file JSON payloads, validated by `(modified, len)`.
    file_cache: Arc<Mutex<FileCache>>,
    /// Cached `GET /api/notes` response keyed by `review.json` and referenced file stamps.
    notes_cache: Arc<Mutex<Option<Arc<NotesCache>>>>,
    /// [`Site::pool_uses`] when the background pool last took or handed out this project: a
    /// full pool closes the idle one used longest ago ([`evict_idle_when_full`]).
    used: u64,
}

impl Project {
    fn definitions(&self) -> Definitions {
        self.definitions
            .get_or_init(|| Definitions::new(Arc::clone(&self.repo)))
            .clone()
    }

    /// Lets go of the replies cached for the window, as the project leaves it for the
    /// background pool: up to [`FILE_CACHE_MAX_BYTES`] of highlighted files that only a window
    /// asks for, and that are read again should the project be opened again.
    fn forget_replies(&self) {
        *lock(&self.file_cache) = FileCache::default();
        *lock(&self.notes_cache) = None;
    }

    /// Stops the project: its index first, as telling it to stop waits for nothing, then its
    /// runner, and with it its agents.
    fn close(&self) {
        if let Some(defs) = self.definitions.get() {
            defs.close();
        }
        self.runner.close();
    }
}

/// The reply to `/api/repo` when a project is open; `null` when none is.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RepoInfo<'a> {
    name: String,
    root: String,
    branch: String,
    files: Vec<String>,
    bench: Option<&'a str>,
    warning: Option<String>,
    /// The repository's name in team memory ([`Repo::memory_name`]); `None` without an
    /// `origin` remote, when the Remember dialog offers only the whole team's memory.
    memory_repo: Option<String>,
    /// Per-file git status codes (`"M"`, `"A"`, `"D"`, `"R"`, `"?"`) in the working tree.
    file_status: std::collections::HashMap<String, String>,
}

/// The body of `POST /api/open-editor`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenEditorBody {
    path: String,
    #[serde(default)]
    line: Option<u64>,
}

/// The body of `POST /api/highlight`: a fenced code block of an agent's reply.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HighlightBody {
    /// What its fence calls the language (`rust`, `ts`).
    language: String,
    text: String,
}

/// The reply to `POST /api/highlight`.
#[derive(Debug, Serialize)]
struct HighlightView<'a> {
    lines: HighlightedLines<'a>,
}

/// An entry of the reply to `/api/recent`.
#[derive(Debug, Serialize)]
struct RecentProject {
    path: String,
    name: String,
    /// Whether the folder is still there; a moved or deleted one is listed, greyed out.
    exists: bool,
}

/// The reply to `/api/settings`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SettingsView<'a> {
    settings: &'a Settings,
    /// Why the settings file is not in use; saving is refused while this is set.
    problem: Option<String>,
    /// The file's revision, which a save names (`settings::save`).
    revision: String,
    /// The settings file, for the dialog to name; `None` without a home directory.
    file: Option<String>,
    /// Whether there is a configuration directory but no settings file in it yet, so the
    /// startup wizard opens on first launch.
    first_run: bool,
    /// Every agent, built-in ones first; `None` while the agent scan runs.
    agents: Option<Vec<AgentView<'a>>>,
    /// Team memory: whether hippius-mem is installed and set up.
    memory: MemoryView,
    /// External tools found on the search path; `None` while the agent scan runs.
    tools: Option<ToolsView>,
    /// The smallest and largest code font size.
    font_sizes: [u8; 2],
    tab_widths: [u8; 3],
}

/// Team memory as the settings dialog shows it.
#[derive(Debug, Serialize)]
struct MemoryView {
    /// Whether a check or a set up runs, so the page asks again shortly.
    pending: bool,
    /// `None` while a check runs.
    state: Option<MemoryStateView>,
    /// The last set up; `None` before the first.
    setup: Option<memory::Setup>,
    /// Detected storage backend (`local` trial vault vs paid remote `s3` bucket).
    backend: BackendInfo,
}

/// [`memory::State`] with its path as text.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum MemoryStateView {
    Missing,
    Unconfigured {
        path: String,
        problem: Option<String>,
    },
    Ready {
        path: String,
    },
}

impl From<memory::Status> for MemoryView {
    fn from(status: memory::Status) -> Self {
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let state = status.state.map(|state| match state {
            memory::State::Missing => MemoryStateView::Missing,
            memory::State::Unconfigured { path, problem } => MemoryStateView::Unconfigured {
                path: text(&path),
                problem,
            },
            memory::State::Ready { path } => MemoryStateView::Ready { path: text(&path) },
        });
        Self {
            pending: state.is_none() || status.setup == Some(memory::Setup::Running),
            state,
            setup: status.setup,
            backend: status.backend,
        }
    }
}

/// External tools found on the search path, for the startup wizard's readiness check.
#[derive(Debug, Serialize)]
struct ToolsView {
    git: Option<String>,
    npx: Option<String>,
    gh: Option<String>,
}

/// The body of `PUT /api/settings`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveSettings {
    /// The revision of the settings file the change started from.
    revision: String,
    settings: RawSettings,
}

/// The body of `POST /api/settings/reset`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResetSettings {
    /// The revision of the settings file the engineer chose to reset.
    revision: String,
}

/// The body of `POST /api/agents/models`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModelsRequest {
    /// The agents whose models the page shows, by name.
    agents: Vec<String>,
    /// The page's custom agents, saved or not: the wizard saves only when it finishes. A
    /// name found here is probed with this command, before the saved settings' one.
    #[serde(default)]
    custom_agents: Vec<CustomAgent>,
}

/// The reply to `POST /api/agents/models`.
#[derive(Debug, Serialize)]
struct ModelsView {
    /// Whether any report is still loading, so the page asks again shortly.
    loading: bool,
    /// Each asked-for agent's report, by name.
    models: BTreeMap<String, ModelReport>,
}

/// An agent as the settings dialog lists it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentView<'a> {
    name: &'a str,
    command: &'a str,
    built_in: bool,
    /// Where the agent's program is; `None` when it is not installed.
    found: Option<String>,
}

/// The reply to `GET /api/usage` and `POST /api/usage/refresh`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageView {
    scope: Scope,
    has_project: bool,
    project_name: Option<String>,
    range: Range,
    scanning: bool,
    polling: bool,
    ledger_file: Option<String>,
    summary: Totals,
    /// Installed built-in agents, installed/used custom agents, and any other agent with
    /// recorded usage in the selected window; `None` while the agent scan runs.
    agents: Option<Vec<UsageAgentView>>,
}

/// One agent's live quota and filtered Postil activity in [`UsageView`].
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UsageAgentView {
    name: String,
    built_in: bool,
    found: Option<String>,
    enabled: bool,
    quota: QuotaReport,
    activity: AgentActivity,
}

/// The reply to `GET /api/layout`.
#[derive(Debug, Serialize)]
struct LayoutView {
    #[serde(flatten)]
    layout: Layout,
    /// The widths a double-click on a divider resets to.
    defaults: Layout,
    limits: LayoutLimits,
}

/// The smallest and largest width of each resizable pane, in CSS px.
#[derive(Debug, Serialize)]
struct LayoutLimits {
    sidebar: [u32; 2],
    tray: [u32; 2],
    map: [u32; 2],
}

/// The body of `POST /api/run`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SendRun {
    /// The agent's name; the settings' agent when absent.
    agent: Option<String>,
    /// The ids of the notes to send, in order.
    notes: Vec<String>,
}

/// The body of `POST /api/run/permission`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerPermission {
    /// The run that asks, `R3`.
    run: String,
    /// The request's number, as the run's log gives it (the agent's, counting on across the
    /// turns of a kept agent).
    request: usize,
    /// The id of the option chosen, one the agent offered.
    option: String,
}

/// The body of `POST /api/run/cancel`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CancelRun {
    /// The run to stop, `R3`.
    run: String,
}

/// The body of `POST /api/run/review`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewRun {
    /// The run to review, `R3`.
    of: String,
    /// The reviewers for this review, in order, each an enabled agent and its model: the
    /// engineer's pick in the run's dialog. Missing, the settings' reviewers review.
    #[serde(default)]
    reviewers: Option<Vec<AgentSlot>>,
}

/// The body of `PATCH /api/notes?id=N1`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EditNote {
    /// The note's new text.
    body: String,
}

/// The body of `POST /api/memory/draft`: the note a memory is drafted from.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DraftRequest {
    note: String,
}

/// The reply to `POST /api/memory/draft`. `fallback` is the note's text, which the dialog opens
/// with when no draft comes.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum DraftReply {
    /// No draft run: the note was never sent, or its thread ended or has no worktree record.
    Fallback { body: String },
    /// The draft run started; its view's `draft` holds the draft once it is over.
    Run { run: String, fallback: String },
}

/// The body of `POST /api/run/follow`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FollowRun {
    /// The run to follow up, the latest of its thread: `R3`.
    of: String,
    /// What the engineer asks.
    text: String,
}

/// The body of `POST /api/thread/apply`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApplyThreadBody {
    thread: String,
    #[serde(default)]
    three_way: bool,
}

/// The body of the `POST` routes under `/api/thread`: `apply`, `discard`, `pr`, `pr/state`,
/// `pr/push`, `pr/ready`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ThreadBody {
    /// The thread, by its first run: `R3`.
    thread: String,
}

/// The body of `POST /api/thread/pr/merge`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct MergeThreadPrBody {
    thread: String,
    #[serde(default)]
    method: crate::github::MergeMethod,
    #[serde(default)]
    cleanup: bool,
}

/// The body of `POST /api/thread/fix-ci`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FixThreadCiBody {
    thread: String,
    latest_run: String,
}

/// The body of `POST /api/thread/address-comments`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddressPrCommentsBody {
    latest_run: String,
    comments: Vec<crate::github::GhPrComment>,
}

/// The body of `POST /api/run/question`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AnswerQuestion {
    /// The run that asks, `R3`.
    run: String,
    /// The question's number, as the run's log gives it.
    request: usize,
    /// The form's values by field, or `null` to skip the question.
    content: Option<serde_json::Map<String, serde_json::Value>>,
}

/// The reply to `/api/run/preview`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewView {
    /// The prompt's text, exactly as the agent will receive it.
    prompt: String,
    /// The files linked after the text, relative to the repository root. A folder note's
    /// folder is not among them (`notes::Prompt::files`).
    files: Vec<String>,
    #[serde(flatten)]
    uncommitted: UncommittedView,
}

/// The reply to `/api/run/uncommitted`, and part of `/api/run/preview`'s.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UncommittedView {
    /// How many changes the engineer's working tree has since the last commit, as `git status`
    /// lists them, which the thread, started from that commit, does not see (docs/design.md,
    /// "Threads"); `None` when the status could not be read, which the page says.
    uncommitted: Option<usize>,
    /// The files asked about among them (the linked files of a preview, the file of an ask):
    /// their notes' lines may not match the agent's copy.
    uncommitted_noted: Vec<String>,
    /// Why `git status` failed, when `uncommitted` is `None`.
    uncommitted_error: Option<String>,
}

/// The body of `POST /api/run/ask`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AskRun {
    /// The question, a new note as `POST /api/notes` takes one.
    note: NewNote,
}

/// The body of `POST /api/memory/join`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct JoinBundleBody {
    bundle: String,
}

/// The body of `POST /api/open` and `POST /api/init`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FolderRequest {
    path: PathBuf,
    /// Whether to stop a run under way in another project; refused (409) without it. The
    /// page sends it once the engineer agreed.
    #[serde(default)]
    stop: bool,
    /// Whether to keep a busy previous project alive in the background instead of stopping it.
    #[serde(default)]
    keep_background: bool,
}

/// What opening another project does while the open one has a run under way.
#[derive(Debug, Clone, Copy)]
enum LiveRun {
    /// Refuses to open it, so the page can ask first.
    Refuse,
    /// Stops the run.
    Stop,
    /// Keeps the previous project alive in `Site::background_projects`.
    KeepBackground,
}

/// The reply to `POST /api/analysis/check` ([`Site::check_analysis`]), as `{"state": ...}`.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
enum CheckView {
    /// `checked` is `HEAD`, or another window started the update for it.
    Same,
    /// `checked` moved to `HEAD` with no run.
    Untouched,
    /// `checked` is gone, or no ancestor of `HEAD`: the pane offers Update.
    Diverged,
    /// The forced update `run` started at the commit whose short id is `commit`.
    Updated { run: String, commit: String },
    /// The update could not start, for `reason`; the next check tries again.
    Blocked { reason: String },
}

/// The reply to `/api/file`.
#[derive(Debug, Serialize)]
struct FileView<'a> {
    path: &'a str,
    /// Whether the file's language has definitions to jump to.
    definitions: bool,
    lines: HighlightedLines<'a>,
}

impl Site {
    /// A site with no project open, keeping its files in `config` (`None` turns the recent
    /// list and the settings off), and threads' worktrees under `home` (`None` refuses every
    /// send).
    fn new(
        config: Option<&Path>,
        home: Option<&Path>,
        bench: Option<&str>,
        agents: Scanner,
        signals: Signals,
    ) -> Self {
        // A test that sets no memory up must not run the machine's hippius-mem, whose `doctor`
        // writes a probe into the engineer's vault: its memory finds no program.
        #[cfg(not(test))]
        let memory = Memory::new(agents.clone());
        #[cfg(test)]
        let memory = Memory::new(Scanner::new(OsString::new));
        let hub = HubManager::new(
            config.map(|dir| dir.join("hub.json")),
            agents.clone(),
            memory.clone(),
            Arc::clone(&signals.hub),
        );
        let plans = Arc::new(PlanManager::new(config.map(|dir| dir.join("plans.json"))));
        let autopilot = AutopilotManager::new(config.map(|dir| dir.join("autopilot-history.json")));
        Self {
            project: RwLock::new(None),
            background_projects: Mutex::new(std::collections::HashMap::new()),
            open_lock: Mutex::new(()),
            pool_uses: AtomicU64::new(0),
            settings_lock: Mutex::new(()),
            highlighter: Highlighter::new(),
            bench: bench.map(str::to_owned),
            recent_file: config.map(|dir| dir.join("recent.json")),
            settings_file: config.map(|dir| dir.join(SETTINGS_FILE)),
            settings_cache: Mutex::new(None),
            layout_file: config.map(|dir| dir.join("layout.json")),
            usage_file: config.map(|dir| dir.join("usage.jsonl")),
            ledger_cache: Mutex::new(None),
            quote_cache: Mutex::new(None),
            user_name: std::sync::OnceLock::new(),
            home: home.map(Path::to_owned),
            models: ModelProber::live(agents.clone()),
            memory,
            hub,
            plans,
            autopilot,
            autopilot_lock: Mutex::new(()),
            closing: AtomicBool::new(false),
            agents,
            quotas: QuotaPoller::live(),
            sessions: SessionScanner::disabled(),
            signals,
        }
    }

    pub(crate) fn with_session_scanner(mut self, sessions: SessionScanner) -> Self {
        self.sessions = sessions;
        self
    }

    /// Starts backend background daemons (continuous Hub sync scheduler and proactive event
    /// handlers: CI log pre-fetch, native notifications, and Autopilot rule evaluation).
    /// Uses weak references to `self` so dropping `Site` on quit is never blocked.
    pub(crate) fn start_background_services(self: &Arc<Self>) {
        if self.bench.is_some() {
            return;
        }
        let weak_events = Arc::downgrade(self);
        self.hub.set_event_listener(Arc::new(move |events, items| {
            let Some(site) = weak_events.upgrade() else {
                return;
            };
            site.handle_hub_events(events, items);
        }));
        let weak_interval = Arc::downgrade(self);
        let weak_mem = Arc::downgrade(self);
        let weak_tick = Arc::downgrade(self);
        self.hub.start_scheduler(
            Arc::new(move || {
                weak_interval
                    .upgrade()
                    .map_or(std::time::Duration::from_secs(120), |site| {
                        std::time::Duration::from_secs(
                            site.current_settings().autopilot().sync_interval_secs,
                        )
                    })
            }),
            Arc::new(move || {
                weak_mem.upgrade().is_some_and(|site| {
                    triages_with_memory(&site.current_settings(), site.memory.is_ready())
                })
            }),
            Arc::new(move || {
                weak_tick
                    .upgrade()
                    .is_some_and(|site| site.drain_pending_autopilot())
            }),
        );
    }

    fn handle_hub_events(&self, events: &[crate::hub::HubEvent], items: &[crate::hub::HubItem]) {
        // A sync that ends as the window closes neither fetches CI logs nor notifies.
        if self.is_closing() {
            return;
        }
        let settings = self.current_settings();
        crate::autopilot::notify_events(events, settings.autopilot().notifications);
        // Run Autopilot first so any CI log fetched synchronously is already cached before the
        // background prefetch runs, avoiding duplicate `gh run view --log-failed` spawns.
        self.process_autopilot_events(events, items);
        crate::autopilot::prefetch_ci_failures(
            self.agents.clone(),
            self.hub.clone(),
            events,
            items,
        );
    }

    /// Returns a live [`Runner`] for `path` (reusing the open project or a background project, or
    /// lazily constructing a pooled background project without switching the UI's open repo).
    pub(crate) fn runner_for_repo(&self, path: &Path) -> Result<Arc<Runner>> {
        let repo = Repo::open(path)?;
        let root = repo.root().to_path_buf();
        // Hold the open lock for the whole lookup-or-create: `open_with_settings` checks the
        // background pool and then commits a fresh runner, so without it a runner made here
        // in between would land in the pool while the open project got a second one, and
        // two runners would drive the same repository.
        let _opening = lock(&self.open_lock);
        if let Some(open) = self
            .project
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            && open.repo.root() == root
        {
            return Ok(Arc::clone(&open.runner));
        }
        if let Some(existing) = lock(&self.background_projects).get_mut(&root) {
            self.touch(existing);
            return Ok(Arc::clone(&existing.runner));
        }
        // Made with the pool's lock released: its runner reads the pipelines file under that
        // file's lock, which another window can hold for up to `files::LOCK_WAIT`, and the
        // Hub's and Autopilot's views read the pool. `open_lock`, held, keeps any other
        // project for the repository from being made meanwhile.
        let mut project = self.new_project(repo, None);
        self.touch(&mut project);
        let runner = Arc::clone(&project.runner);
        let evicted = {
            let mut bg = lock(&self.background_projects);
            // Checked under the pool's lock, which `shutdown` drains it under after it sets
            // `closing`: a runner put in now would be one nothing closes, its agents
            // outliving the window.
            if self.is_closing() {
                drop(bg);
                project.close();
                return Err(Error::Closing("the window"));
            }
            let evicted = evict_idle_when_full(&mut bg);
            bg.insert(root, project);
            evicted
        };
        if let Some(old) = evicted {
            old.close();
        }
        Ok(runner)
    }

    /// Every live project's root and runner: the open one, then the background pool's. Read
    /// under both locks at once, as a switch moves a project between the two
    /// ([`Site::commit_open_project`]): read one after the other, a project switched meanwhile
    /// would be listed twice or not at all. The runners are used once both locks are released.
    fn live_runners(&self) -> Vec<(PathBuf, Arc<Runner>)> {
        let project = self.project.read().unwrap_or_else(PoisonError::into_inner);
        let bg = lock(&self.background_projects);
        let open = project
            .iter()
            .map(|project| (project.repo.root().to_path_buf(), &project.runner));
        let pooled = bg
            .iter()
            .map(|(root, project)| (root.clone(), &project.runner));
        open.chain(pooled)
            .map(|(root, runner)| (root, Arc::clone(runner)))
            .collect()
    }

    fn active_pipeline_counts(&self) -> (usize, std::collections::HashSet<PathBuf>) {
        let mut total = 0usize;
        let mut active_repos = std::collections::HashSet::new();
        for (root, runner) in self.live_runners() {
            let count = runner.active_pipeline_count();
            if count > 0 {
                total += count;
                active_repos.insert(root);
            }
        }
        (total, active_repos)
    }

    /// Replaces the memory; it runs in the open project, when one is open, which is opened
    /// again so that its runner hands this memory to its runs.
    #[cfg(test)]
    pub(crate) fn with_memory(mut self, memory: Memory) -> Self {
        self.memory = memory;
        let open = self
            .project
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(open) = open {
            let repo = Repo::open(open.repo.root()).expect("the open project opens again");
            open.close();
            self.open(repo, LiveRun::Stop)
                .expect("no project is open, so none refuses");
        }
        self
    }

    #[cfg(test)]
    pub(crate) fn with_quota_poller(mut self, quotas: QuotaPoller) -> Self {
        self.quotas = quotas;
        self
    }

    /// What `part` takes of the open project, under a brief read lock: the handles it clones
    /// are used after the lock is released, so no disk or git work holds up a project switch.
    /// Two parts taken in one call are of the same project, which two calls could straddle.
    fn open_project<T>(&self, part: impl FnOnce(&Project) -> T) -> Result<T> {
        self.project
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(part)
            .ok_or(Error::NoProject)
    }

    /// The open project's repository.
    fn repo(&self) -> Result<Arc<Repo>> {
        self.open_project(|project| Arc::clone(&project.repo))
    }

    /// Makes `repo` the open project and puts it first among the recent projects. A
    /// benchmark does not count as opening: a scripted run must not reorder the list.
    ///
    /// Opening the project that is open keeps its runner, and with it a run under way and
    /// the kept agent: the page only reloads. Opening another one stops the open project's
    /// agent, and `live` says whether to do that during a run (decided with the owner on
    /// 2026-11-23: the page asks first). The page workers answer requests side by side
    /// (`spawn_site_worker`), so the check is made again under the project's write lock, as
    /// the switch is made; a review's next stage, which starts without a request, counts as
    /// under way ([`Runner::busy`]). Opens are serialized by `open_lock`, which
    /// [`Site::runner_for_repo`] takes too, so a repository never gets two runners. Takes the
    /// runner's slot lock while it borrows the project; the runner never reaches back into the
    /// site.
    ///
    /// # Errors
    ///
    /// [`Error::RunInOpenProject`] when `live` is [`LiveRun::Refuse`], `repo` is another
    /// project, and the open project has a run or a review under way.
    fn open(&self, repo: Repo, live: LiveRun) -> Result<()> {
        self.open_with_settings(repo, live, None)
    }

    fn open_with_settings(
        &self,
        repo: Repo,
        live: LiveRun,
        settings: Option<&Settings>,
    ) -> Result<()> {
        // Serialize concurrent `open` calls without holding `self.project.write()` across disk
        // I/O, settings parsing, and runner/definitions construction.
        let _opening = lock(&self.open_lock);
        let same = {
            let project = self.project.read().unwrap_or_else(PoisonError::into_inner);
            let open = project.as_ref();
            let same = open.is_some_and(|open| open.repo.root() == repo.root());
            if !same
                && matches!(live, LiveRun::Refuse)
                && open.is_some_and(|open| open.runner.busy())
            {
                return Err(Error::RunInOpenProject);
            }
            same
        };
        if same {
            let warning = self.record_recent(repo.root());
            let mut project = self.project.write().unwrap_or_else(PoisonError::into_inner);
            if let Some(open) = project.as_mut() {
                open.warning = warning;
                return Ok(());
            }
        }
        let team_memory = settings.map_or_else(
            || self.current_settings().team_memory(),
            Settings::team_memory,
        );
        let committed_repo = self.commit_open_project(repo, live, team_memory)?;
        let warning = self.record_recent(committed_repo.root());
        if warning.is_some() {
            let mut project = self.project.write().unwrap_or_else(PoisonError::into_inner);
            if let Some(open) = project.as_mut()
                && open.repo.root() == committed_repo.root()
            {
                open.warning = warning;
            }
        }
        Ok(())
    }

    fn record_recent(&self, root: &Path) -> Option<String> {
        match (&self.recent_file, &self.bench) {
            (_, Some(_)) => None,
            (None, None) => Some(format!("recent projects are off: {}", Error::NoHome)),
            (Some(file), None) => recent::record(file, root)
                .err()
                .map(|error| error_chain(&error)),
        }
    }

    /// A project for `repo` with a runner of its own, and its index not started: the window
    /// starts it on open ([`Project::definitions`]), Autopilot's background runs never need it.
    fn new_project(&self, repo: Repo, warning: Option<String>) -> Project {
        let repo = Arc::new(repo);
        let runner = Runner::new(
            Arc::clone(&repo),
            self.agents.clone(),
            self.memory.clone(),
            self.signals.clone(),
            self.home.clone(),
            self.usage_file.clone(),
        );
        Project {
            repo,
            runner,
            definitions: std::sync::OnceLock::new(),
            warning,
            file_cache: Arc::new(Mutex::new(FileCache::default())),
            notes_cache: Arc::new(Mutex::new(None)),
            used: 0,
        }
    }

    /// Marks `project` used now, for the background pool's least-recently-used order.
    fn touch(&self, project: &mut Project) {
        project.used = self.pool_uses.fetch_add(1, Ordering::Relaxed) + 1;
    }

    fn commit_open_project(
        &self,
        repo: Repo,
        live: LiveRun,
        team_memory: TeamMemory,
    ) -> Result<Arc<Repo>> {
        // A project the pool does not hold is made before the locks below are taken: its
        // runner reads the pipelines file under that file's lock, which another window can
        // hold for up to `files::LOCK_WAIT`, and every request reads `project`. The caller
        // holds `open_lock`, so until the switch only a shutdown takes the repository out of
        // the pool, and nothing puts it in.
        let root = repo.root().to_path_buf();
        let pooled = lock(&self.background_projects).contains_key(&root);
        let mut fresh = (!pooled).then(|| self.new_project(repo, None));
        let switched = self.switch_project(&root, &mut fresh, live);
        // Made for a switch that was refused: closed with no lock held.
        if let Some(unused) = fresh {
            unused.close();
        }
        let (repo_arc, restored_defs, to_close) = switched?;
        if let Some(defs) = restored_defs {
            defs.refresh();
        }
        // Switch `Memory` and close retired projects strictly outside both locks.
        self.memory.open_project(&repo_arc);
        if team_memory.enabled() {
            drop(self.memory.state());
        }
        for retired in to_close {
            retired.close();
        }
        Ok(repo_arc)
    }

    /// Makes the project at `root` the open one: the background pool's, or else `fresh`, which
    /// is taken only then. Returns its repository, the index it kept from an earlier time in
    /// the window, and the projects for the caller to close once no lock is held.
    fn switch_project(
        &self,
        root: &Path,
        fresh: &mut Option<Project>,
        live: LiveRun,
    ) -> Result<(Arc<Repo>, Option<Definitions>, Vec<Project>)> {
        // Transfer between `self.project` and `self.background_projects` under one lock pair
        // (`project.write()` -> `background_projects.lock()`) so a live project is never absent
        // from both collections during a switch, and check `self.is_closing()` under those locks
        // so a concurrent `Site::shutdown()` can neither race `bg` nor leave an orphaned runner.
        let mut project = self.project.write().unwrap_or_else(PoisonError::into_inner);
        if self.is_closing() {
            return Err(Error::Closing("the window"));
        }
        if matches!(live, LiveRun::Refuse)
            && project.as_ref().is_some_and(|open| open.runner.busy())
        {
            return Err(Error::RunInOpenProject);
        }
        let mut bg = lock(&self.background_projects);
        if self.is_closing() {
            return Err(Error::Closing("the window"));
        }
        // Neither only once a shutdown drained the pool, which the check above answered.
        let mut next = bg
            .remove(root)
            .or_else(|| fresh.take())
            .ok_or(Error::Closing("the window"))?;
        next.warning = None;
        let repo_arc = Arc::clone(&next.repo);
        // An index kept from an earlier time in the window looks at the files again, in the
        // caller; a project new to the window starts building its index at once.
        let restored_defs = next.definitions.get().cloned();
        if restored_defs.is_none() {
            drop(next.definitions());
        }
        let to_close = match project.replace(next) {
            Some(old) => self.retire(old, live, &mut bg),
            None => Vec::new(),
        };
        Ok((repo_arc, restored_defs, to_close))
    }

    /// What becomes of `old`, the project the window just left, as `live` says: returned to be
    /// closed once the caller holds no lock, or kept in the background pool `bg`, with the
    /// idle project that made room for it returned instead. Asked to stop, only a pipeline
    /// waiting at its gate keeps the project; else whatever is under way does, and a project
    /// with nothing under way is sealed as it is found idle ([`Runner::seal_if_idle`]).
    fn retire(
        &self,
        mut old: Project,
        live: LiveRun,
        bg: &mut std::collections::HashMap<PathBuf, Project>,
    ) -> Vec<Project> {
        let close = match live {
            LiveRun::Stop => old.runner.busy() || !old.runner.has_active_pipeline(),
            LiveRun::Refuse | LiveRun::KeepBackground => old.runner.seal_if_idle(),
        };
        if close {
            return vec![old];
        }
        old.forget_replies();
        self.touch(&mut old);
        let evicted = evict_idle_when_full(bg);
        bg.insert(old.repo.root().to_path_buf(), old);
        evicted.into_iter().collect()
    }

    /// The reply to `request`: a page file, or the API route its path names. Each route is
    /// listed once, by its path, and takes the methods its arm lists; any other method gets
    /// 405 with what the route takes.
    pub(crate) fn respond(&self, request: &Request<Vec<u8>>) -> Reply {
        let uri = request.uri();
        let method = request.method();
        if let Some(asset) = page_asset(uri.path()) {
            return if *method == Method::GET {
                asset
            } else {
                not_allowed("GET")
            };
        }
        let query = uri.query().unwrap_or("");
        let body = request.body();
        match uri.path() {
            "/api/repo" => on(method, &Method::GET, "GET", || self.repo_info()),
            "/api/recent" => on(method, &Method::GET, "GET", || Ok(self.recent())),
            "/api/welcome/quote" => {
                on(
                    method,
                    &Method::GET,
                    "GET",
                    || Ok(self.welcome_quote(query)),
                )
            }
            "/api/open" => on(method, &Method::POST, "POST {\"path\": ...}", || {
                self.open_folder(body, Repo::open)
            }),
            "/api/init" => on(method, &Method::POST, "POST {\"path\": ...}", || {
                self.open_folder(body, Repo::init)
            }),
            "/api/file" => match *method {
                Method::GET => match query_value(query, "path") {
                    Some(path) => json_or_error(self.file_view(&path)),
                    None => bad_request("expected ?path=<percent-encoded path>"),
                },
                _ => not_allowed("GET"),
            },
            path if path == "/api/definitions" || path.starts_with("/api/definitions/") => {
                self.respond_definitions(path, method, query)
            }
            "/api/notes" => self.respond_notes(method, query, body),
            "/api/notes/resolve" => match *method {
                Method::POST => self.change_note(query, |repo, runner, id| {
                    // An ask's thread ends first, freeing its worktree; refused while it runs.
                    if notes::is_ask(repo, id)? {
                        runner.end_ask(id)?;
                    }
                    notes::resolve(repo, id)
                }),
                _ => not_allowed("POST ?id=<note id> with no body"),
            },
            "/api/notes/reopen" => match *method {
                Method::POST => self.change_note(query, |repo, _, id| notes::reopen(repo, id)),
                _ => not_allowed("POST ?id=<note id> with no body"),
            },
            "/api/folders" => match *method {
                Method::GET => json_or_error(
                    self.repo()
                        .map(|repo| to_json(&folders::load(&repo.folders_file()))),
                ),
                Method::PUT => json_or_error(self.save_folders(body)),
                _ => not_allowed("GET the open folders or PUT them"),
            },
            "/api/settings" => match *method {
                Method::GET => reply(StatusCode::OK, "application/json", self.settings()),
                Method::PUT => json_or_error(self.save_settings(body)),
                _ => not_allowed("GET the settings or PUT new ones"),
            },
            "/api/settings/reset" => on(
                method,
                &Method::POST,
                "POST the revision the reset starts from",
                || self.reset_settings(body),
            ),
            path if path.starts_with("/api/agents/") => self.respond_agents(path, method, body),
            path if path == "/api/memory" || path.starts_with("/api/memory/") => {
                self.respond_memory(request)
            }
            path @ ("/api/usage" | "/api/usage/refresh" | "/api/search" | "/api/working-diff"
            | "/api/open-editor" | "/api/highlight") => {
                self.respond_workspace(path, method, query, body)
            }
            "/api/layout" => match *method {
                Method::GET => reply(StatusCode::OK, "application/json", self.layout()),
                Method::PUT => json_or_error(self.save_layout(body)),
                _ => not_allowed("GET the pane widths or PUT new ones"),
            },
            path if path.starts_with("/api/analysis") => self.respond_analysis(request),
            "/api/runs" => on(method, &Method::GET, "GET", || self.runs()),
            path if path == "/api/run" || path.starts_with("/api/run/") => {
                self.respond_run(path, method, query, body)
            }
            path if path == "/api/thread" || path.starts_with("/api/thread/") => {
                self.respond_thread(path, method, query, body)
            }
            path if path == "/api/plans" || path.starts_with("/api/plans/") => {
                self.respond_plans(path, method, query, body)
            }
            // The Hub's, Autopilot's, a lane's or a pull request's (`hub_routes.rs`), or none.
            path => self.respond_hub_or_lane(path, method, query, body),
        }
    }

    /// The open project, or `null`: the page then shows the welcome screen.
    fn repo_info(&self) -> Result<Vec<u8>> {
        let Ok((repo, warning)) =
            self.open_project(|project| (Arc::clone(&project.repo), project.warning.clone()))
        else {
            return Ok(b"null".to_vec());
        };
        let (branch, memory_repo, files_and_status) = std::thread::scope(|scope| {
            let files_handle = scope.spawn(|| repo.files_and_statuses());
            let branch = repo.branch();
            let memory_repo = repo.memory_name();
            let files_and_status = files_handle
                .join()
                .expect("repo.files_and_statuses worker does not panic");
            (branch, memory_repo, files_and_status)
        });
        let (files, file_status) = files_and_status?;
        let info = RepoInfo {
            name: repo.name(),
            root: repo.root().to_string_lossy().into_owned(),
            branch: branch?,
            files,
            bench: self.bench.as_deref(),
            warning,
            memory_repo,
            file_status,
        };
        Ok(to_json(&info))
    }

    fn respond_workspace(&self, path: &str, method: &Method, query: &str, body: &[u8]) -> Reply {
        match path {
            "/api/usage" => on(method, &Method::GET, "GET", || {
                self.usage_view(query, QuotaFetch::Cached)
            }),
            "/api/usage/refresh" => on(method, &Method::POST, "POST", || {
                self.usage_view(query, QuotaFetch::Refresh)
            }),
            "/api/search" => on(method, &Method::GET, "GET ?q=<query>", || {
                self.search_repo(query)
            }),
            "/api/working-diff" => on(method, &Method::GET, "GET", || self.working_diff()),
            "/api/open-editor" => on(
                method,
                &Method::POST,
                "POST {\"path\": \"...\", \"line\": 1}",
                || self.open_in_editor(body),
            ),
            "/api/highlight" => on(
                method,
                &Method::POST,
                "POST {\"language\": \"rust\", \"text\": \"...\"}",
                || self.highlight(body),
            ),
            _ => not_found(),
        }
    }

    fn search_repo(&self, query: &str) -> Result<Vec<u8>> {
        let q = query_value(query, "q")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::BadRequest("expected ?q=<search-query>".to_owned()))?;
        // A filter that cannot be read is refused: dropping it would search what was not asked.
        let case_sensitive = matches!(query_param(query, "case")?.as_deref(), Some("1" | "true"));
        let regex = matches!(query_param(query, "regex")?.as_deref(), Some("1" | "true"));
        let path_glob = query_param(query, "path")?;
        let repo = self.repo()?;
        let matches = repo.grep(&q, case_sensitive, regex, path_glob.as_deref())?;
        Ok(to_json(&serde_json::json!({ "matches": matches })))
    }

    fn working_diff(&self) -> Result<Vec<u8>> {
        Ok(to_json(&self.repo()?.working_diff()?))
    }

    /// Colors a fenced code block as the code pane colors a file of its language. It reads
    /// no file, so it needs no open project; a language with no grammar gives plain lines.
    fn highlight(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: HighlightBody = parse_body(body, Error::BadRequest)?;
        let lines = self.highlighter.block(&request.language, &request.text)?;
        Ok(to_json(&HighlightView { lines }))
    }

    fn open_in_editor(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: OpenEditorBody = parse_body(body, Error::BadRequest)?;
        let repo = self.repo()?;
        let rel = request.path.trim();
        // The path rule of reading a file (`Repo::inside`): no `..`, no absolute path, and
        // nothing of git's own, through a link either.
        let named = repo.inside(rel)?;
        let canonical_root = std::fs::canonicalize(repo.root()).map_err(|error| {
            Error::BadRequest(format!("cannot resolve repository root: {error}"))
        })?;
        let full = std::fs::canonicalize(&named)
            .map_err(|_| Error::BadRequest(format!("file not found: {rel}")))?;
        if !full.starts_with(&canonical_root) || !full.is_file() {
            return Err(Error::BadRequest(format!(
                "path escapes repository or is not a regular file: {rel}"
            )));
        }
        let search_path = self.agents.wait();
        let target_arg = match request.line.filter(|&l| l >= 1) {
            Some(line) => format!("{}:{line}", full.display()),
            None => full.display().to_string(),
        };
        let mut command = if let Some(cmd) = agents::find_program("cursor", &search_path)
            .or_else(|| agents::find_program("code", &search_path))
        {
            let mut command = std::process::Command::new(cmd);
            command
                .args(["--goto", &target_arg])
                .env("PATH", &search_path);
            command
        } else {
            let mut command = std::process::Command::new("/usr/bin/open");
            command.args(["-t", &full.display().to_string()]);
            command
        };
        // The editor's launcher writes nothing Postil reads, and must not write into Postil's
        // own output or wait on its input.
        let mut child = command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(Error::OpenEditor)?;
        // Reaped off the request thread, so an editor launcher that ends is not left a zombie.
        // Without a thread to wait on it, it is reaped when Postil exits: no worse than before.
        let _reaper = std::thread::Builder::new()
            .name("editor-reaper".to_owned())
            .spawn(move || child.wait());
        Ok(b"{}".to_vec())
    }

    fn recent(&self) -> Vec<u8> {
        let listed = self.recent_file.as_deref().map(recent::list);
        // `exists` checks each folder on the request thread. A folder on a network volume that
        // is gone can make that slow; accepted, as ten checks on local disks take microseconds.
        let projects: Vec<RecentProject> = listed
            .unwrap_or_default()
            .into_iter()
            .map(|path| {
                let folder = Path::new(&path);
                RecentProject {
                    name: folder
                        .file_name()
                        .map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned()),
                    exists: folder.is_dir(),
                    path,
                }
            })
            .collect();
        to_json(&projects)
    }

    /// The reply to `GET /api/welcome/quote`: a cached live quote for the day (or a fresh
    /// random one with `?fresh=1`) plus the user's first name for the Welcome greeting.
    fn welcome_quote(&self, query: &str) -> Vec<u8> {
        const FAILURE_COOLDOWN: std::time::Duration = std::time::Duration::from_mins(10);
        let user_name = self.user_name.get_or_init(resolve_user_first_name).clone();
        // Skip outbound network fetches when config is off (unit & E2E test servers).
        if self.recent_file.is_none() {
            return to_json(&WelcomeQuoteView {
                quote: None,
                author: None,
                live: false,
                user_name,
            });
        }
        let fresh = matches!(query_value(query, "fresh").as_deref(), Some("1" | "true"));
        let today = current_utc_day();
        if !fresh
            && let Some(cached) = lock(&self.quote_cache).as_ref()
            && cached.day == today
        {
            if let Some((quote, author)) = &cached.entry {
                return to_json(&WelcomeQuoteView {
                    quote: Some(quote.clone()),
                    author: Some(author.clone()),
                    live: true,
                    user_name,
                });
            }
            if cached
                .failed_at
                .is_some_and(|at| at.elapsed() < FAILURE_COOLDOWN)
            {
                return to_json(&WelcomeQuoteView {
                    quote: None,
                    author: None,
                    live: false,
                    user_name,
                });
            }
        }
        if let Some((quote, author)) = fetch_live_quote(fresh) {
            *lock(&self.quote_cache) = Some(DailyQuoteCache {
                day: today,
                entry: Some((quote.clone(), author.clone())),
                failed_at: None,
            });
            return to_json(&WelcomeQuoteView {
                quote: Some(quote),
                author: Some(author),
                live: true,
                user_name,
            });
        }
        if !fresh {
            *lock(&self.quote_cache) = Some(DailyQuoteCache {
                day: today,
                entry: None,
                failed_at: Some(std::time::Instant::now()),
            });
        }
        to_json(&WelcomeQuoteView {
            quote: None,
            author: None,
            live: false,
            user_name,
        })
    }

    /// The reply to `POST /api/open` and `POST /api/init`: makes the folder in the body the
    /// open project, through `open_repo` (`Repo::open`, or `Repo::init` to make it a
    /// repository first), and answers `{}`. The page then reloads.
    fn open_folder(&self, body: &[u8], open_repo: fn(&Path) -> Result<Repo>) -> Result<Vec<u8>> {
        let request: FolderRequest = parse_body(body, Error::BadRequest)?;
        let live = if request.keep_background {
            LiveRun::KeepBackground
        } else if request.stop {
            LiveRun::Stop
        } else {
            LiveRun::Refuse
        };
        // Refuse before running `open_repo` (`Repo::init` creates `.git/` on disk) if a live
        // run in a different open project would reject the switch anyway. Snapshot the open
        // root and drop `self.project`'s read lock before running `Repo::open` (`git rev-parse`).
        if matches!(live, LiveRun::Refuse) {
            let busy_root = {
                let project = self.project.read().unwrap_or_else(PoisonError::into_inner);
                project
                    .as_ref()
                    .filter(|open| open.runner.busy())
                    .map(|open| open.repo.root().to_path_buf())
            };
            if let Some(open_root) = busy_root {
                let same_repo =
                    Repo::open(&request.path).is_ok_and(|r| r.root() == open_root.as_path());
                if !same_repo {
                    return Err(Error::RunInOpenProject);
                }
            }
        }
        self.open(open_repo(&request.path)?, live)?;
        Ok(b"{}".to_vec())
    }

    fn file_view(&self, path: &str) -> Result<Vec<u8>> {
        let (repo, file_cache) = self
            .open_project(|project| (Arc::clone(&project.repo), Arc::clone(&project.file_cache)))?;
        let full = repo.inside(path)?;
        if let Some(stamp) = FileStamp::at(&full)
            && let Some(cached) = lock(&file_cache).get(path, stamp)
        {
            return Ok(cached.to_vec());
        }
        let (text, stamp) = Repo::read_inside_with_stamp(full.clone())?;
        let lines = self.highlighter.lines(path, &text)?;
        let view = FileView {
            path,
            definitions: highlight::tags_grammar(path).is_some(),
            lines,
        };
        let mut out = Vec::with_capacity(text.len().saturating_mul(2).saturating_add(256));
        serde_json::to_writer(&mut out, &view).expect(
            "the reply types are plain structs of strings, numbers, and sequences, which always \
             serialize",
        );
        // Only cache when the stamp is unchanged after reading so concurrent edits never
        // populate the cache under a stale stamp.
        if let Some(stamp) = stamp
            && out.len() <= FILE_CACHE_MAX_ENTRY_BYTES
            && FileStamp::at(&full) == Some(stamp)
        {
            lock(&file_cache).insert(path.to_owned(), stamp, Arc::from(out.as_slice()));
        }
        Ok(out)
    }

    /// The reply to `GET /api/definitions?name=x&from=path`: where `x` is defined, those
    /// nearest the file `from` first, or `{"state": "building"}` until the index is first
    /// built. Reads no file: the index is built on its own thread.
    fn definitions(&self, query: &str) -> Result<Vec<u8>> {
        let name = query_value(query, "name")
            .filter(|name| !name.is_empty())
            .ok_or_else(|| {
                Error::BadRequest("expected ?name=<percent-encoded name>&from=<path>".to_owned())
            })?;
        let from = query_value(query, "from").unwrap_or_default();
        let definitions = self.open_project(Project::definitions)?;
        Ok(to_json(&definitions.lookup(&name, &from)))
    }

    /// The reply to `POST /api/definitions/refresh`, which the page sends when the window
    /// regains focus and when a run moves on (`refresh` in `ui/app.js`): the index looks at
    /// the files again, on its own thread. Answers `{}` at once.
    fn refresh_definitions(&self) -> Result<Vec<u8>> {
        self.open_project(Project::definitions)?.refresh();
        Ok(b"{}".to_vec())
    }

    /// The reply to `GET /api/notes`: every note, moved to where its snippet is now. Reads
    /// the review file and never writes it. Cached by `review.json` and referenced file stamps.
    fn notes(&self) -> Result<Vec<u8>> {
        let (repo, notes_cache) = self.open_project(|project| {
            (Arc::clone(&project.repo), Arc::clone(&project.notes_cache))
        })?;
        let cached = lock(&notes_cache).as_ref().map(Arc::clone);
        if let Some(cached) = cached
            && cached.matches(&repo)
        {
            return Ok(cached.json.to_vec());
        }
        // Every stamp is taken before what it stamps is read, so a change made meanwhile leaves
        // the cache older than the disk, to be replaced on the next read, never newer.
        let review_stamp = FileStamp::at(&repo.review_file());
        let (review, path_stamps) =
            notes::current_with(&repo, |review| NotesCache::path_stamps(&repo, review))?;
        let json = to_json(&review);
        // A review file replaced while the notes were placed (or an existing file that failed
        // to open, e.g. `chmod 000`) is not cached, so a permission fix takes effect at once.
        let cacheable = FileStamp::at(&repo.review_file()) == review_stamp
            && !review.has_unreadable_lost_line_note(&repo);
        let entry = cacheable.then(|| {
            Arc::new(NotesCache {
                review_stamp,
                path_stamps,
                json: Arc::from(json.as_slice()),
            })
        });
        *lock(&notes_cache) = entry;
        Ok(json)
    }

    /// The reply to `GET /api/analysis`: the diagrams, each code reference placed where its
    /// code is now, with the files not on the map (`analysis::view`), or `null` when there is
    /// no analysis. With `?at=<commit>`, the diagrams alone, placed where the code is in that
    /// commit (`analysis::at`), for a run's change map. Reads the analysis file and never
    /// writes it.
    fn analysis(&self, query: &str) -> Result<Vec<u8>> {
        let repo = self.repo()?;
        if let Some(commit) = query_value(query, "at") {
            return Ok(to_json(&analysis::at(&repo, &commit)?));
        }
        let analysis = analysis::current(&repo)?.map(|analysis| analysis::view(&repo, analysis));
        Ok(to_json(&analysis))
    }

    /// The reply to `POST /api/analysis` `{"kind": ..., "of": ..., "question": ...}`: starts an
    /// analysis run of the settings' Analyzer (`Runner::analyze`), and answers `{"run": "R5"}`.
    /// The page follows that run by its id: it is not the Run tab's latest.
    fn start_analysis(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: AnalyzeRequest = parse_body(body, Error::BadRequest)?;
        self.analyze(AnalysisJob::New(request))
    }

    /// The reply to `POST /api/analysis/update`, with `{"diagram": "D1"}` or no body for every
    /// diagram: starts an update of the outdated nodes and the files not on the map, as
    /// [`Site::start_analysis`] starts an analysis. An update of every diagram with nothing
    /// to send, while the checkout moved to another history, starts no run, moves `checked`,
    /// and answers `{"run": null}`.
    fn update_analysis(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: UpdateRequest = if body.is_empty() {
            UpdateRequest::default()
        } else {
            parse_body(body, Error::BadRequest)?
        };
        self.analyze(AnalysisJob::Update(request))
    }

    fn analyze(&self, job: AnalysisJob) -> Result<Vec<u8>> {
        let settings = self.current_settings();
        let agent = settings.analyzer()?;
        let run = self.runner()?.analyze(agent, job, settings.team_memory())?;
        Ok(to_json(&serde_json::json!({ "run": run })))
    }

    /// The reply to `POST /api/analysis/check`, which the page sends on each refresh: compares
    /// the analysis's `checked` with `HEAD` (`analysis::check_head`), and starts the forced
    /// update of the settings' Analyzer when the move needs one (`Runner::analyze_checked`).
    /// Answers what happened ([`CheckView`]); a start that is refused is an answer, not an
    /// error, since the page checks with the map closed too. The body is not read.
    fn check_analysis(&self) -> Result<Vec<u8>> {
        let (repo, runner) = self.repo_and_runner()?;
        let view = match analysis::check_head(&repo)? {
            Verdict::Same => CheckView::Same,
            Verdict::Untouched => CheckView::Untouched,
            Verdict::Diverged => CheckView::Diverged,
            Verdict::Update {
                expected,
                head,
                planned,
            } => {
                let settings = self.current_settings();
                match settings.analyzer() {
                    Err(error) => CheckView::Blocked {
                        reason: error_chain(&error),
                    },
                    Ok(agent) => match runner.analyze_checked(
                        agent,
                        settings.team_memory(),
                        expected.as_ref(),
                        &head,
                        planned,
                    )? {
                        StartedUpdate::Started { run, commit } => {
                            CheckView::Updated { run, commit }
                        }
                        StartedUpdate::AlreadyChecked => CheckView::Same,
                        StartedUpdate::Blocked(reason) => CheckView::Blocked { reason },
                    },
                }
            }
        };
        Ok(to_json(&view))
    }

    /// The reply to `POST /api/analysis/start-over`: moves the analysis file to the Trash, one
    /// this build cannot read included, and answers `{"trashed": "<where it went>"}`, or
    /// `{"trashed": null}` when there was no file. Refused while an analysis of this window is
    /// under way: its merge would write a new file as this one goes.
    fn start_analysis_over(&self) -> Result<Vec<u8>> {
        let (repo, runner) = self.repo_and_runner()?;
        if runner.analyzing() {
            return Err(Error::AnalysisRefused(
                "an analysis of this window is under way: wait for it, or stop it".to_owned(),
            ));
        }
        let trashed = analysis::start_over(&repo)?;
        Ok(to_json(&serde_json::json!({ "trashed": trashed })))
    }

    /// The reply to `DELETE /api/analysis?diagram=D3`: deletes the diagram, with the diagrams
    /// below its nodes, and returns the analysis left as `GET /api/analysis` does: placed, with
    /// the files not on the map.
    fn delete_diagram(&self, query: &str) -> Result<Vec<u8>> {
        let id = query_value(query, "diagram")
            .ok_or_else(|| Error::BadRequest("expected ?diagram=<diagram id>".to_owned()))?;
        let repo = self.repo()?;
        let left = analysis::delete(&repo, &id)?;
        Ok(to_json(&analysis::view(&repo, left)))
    }

    /// The reply to `POST /api/notes`: adds the note in the body, saves, and returns all
    /// notes.
    fn add_note(&self, body: &[u8]) -> Result<Vec<u8>> {
        let new: NewNote = parse_body(body, Error::InvalidNote)?;
        let review = notes::add(&*self.repo()?, new)?;
        Ok(to_json(&review))
    }

    /// The reply to `PUT /api/folders` `{"root": "/r", "open": ["src"]}`: saves the folders open
    /// in the file list, and answers `{}`; [`Error::ProjectChanged`] once `root` is no longer
    /// the open project's, as `GET /api/repo` names it.
    fn save_folders(&self, body: &[u8]) -> Result<Vec<u8>> {
        let save: SaveFolders = parse_body(body, Error::BadRequest)?;
        let repo = self.repo()?;
        if save.root != repo.root().to_string_lossy() {
            return Err(Error::ProjectChanged);
        }
        folders::save(&repo.folders_file(), save.folders())?;
        Ok(b"{}".to_vec())
    }

    /// The reply to `PATCH /api/notes?id=N1` `{"body": "..."}`: replaces the note's text, saves,
    /// and returns all notes.
    fn edit_note(&self, id: &str, body: &[u8]) -> Result<Vec<u8>> {
        let edit: EditNote = parse_body(body, Error::InvalidNote)?;
        let review = notes::edit(&*self.repo()?, id, &edit.body)?;
        Ok(to_json(&review))
    }

    /// The reply to `DELETE /api/notes?id=N1`: removes the note, saves, and returns the
    /// other notes.
    fn delete_note(&self, id: &str) -> Result<Vec<u8>> {
        let (repo, runner) = self.repo_and_runner()?;
        let review = notes::delete(&repo, id)?;
        // A run goes with its last note (docs/design.md, "Runs"). The note is deleted by now:
        // a log that cannot be removed is reported, and tried again at the next delete.
        runner.delete_runs_without_notes()?;
        Ok(to_json(&review))
    }

    /// The reply to `POST /api/notes/resolve?id=N1` and `POST /api/notes/reopen?id=N1`:
    /// changes the note's state with `change` (around `notes::resolve` or `notes::reopen`),
    /// and returns all notes.
    fn change_note(
        &self,
        query: &str,
        change: fn(&Repo, &Runner, &str) -> Result<Review>,
    ) -> Reply {
        let Some(id) = query_value(query, "id") else {
            return bad_request("expected ?id=<note id>");
        };
        json_or_error(
            self.repo_and_runner()
                .and_then(|(repo, runner)| change(&repo, &runner, &id))
                .map(|review| to_json(&review)),
        )
    }

    /// The replies to `/api/notes`: GET the notes, POST a new one, PATCH `?id=N1` its text, or
    /// DELETE `?id=N1`.
    fn respond_notes(&self, method: &Method, query: &str, body: &[u8]) -> Reply {
        let id = query_value(query, "id");
        match (method, id) {
            (&Method::GET, _) => json_or_error(self.notes()),
            (&Method::POST, _) => json_or_error(self.add_note(body)),
            (&Method::DELETE, Some(id)) => json_or_error(self.delete_note(&id)),
            (&Method::PATCH, Some(id)) => json_or_error(self.edit_note(&id, body)),
            (&Method::DELETE | &Method::PATCH, None) => bad_request("expected ?id=<note id>"),
            _ => not_allowed(
                "GET the notes, POST a new one, PATCH ?id=N1 its text, or DELETE ?id=N1",
            ),
        }
    }

    /// The replies to `/api/definitions` and `/api/definitions/refresh`.
    fn respond_definitions(&self, path: &str, method: &Method, query: &str) -> Reply {
        match path {
            "/api/definitions" => on(method, &Method::GET, "GET ?name=<name>&from=<path>", || {
                self.definitions(query)
            }),
            "/api/definitions/refresh" => on(method, &Method::POST, "POST with no body", || {
                self.refresh_definitions()
            }),
            _ => not_found(),
        }
    }

    /// The replies to `/api/analysis` and the routes under it. [`Site::respond`] sends every
    /// path that starts with `/api/analysis` here, so a path that is none of these (such as
    /// `/api/analysisx`) is not found here. Takes the whole request so that dispatch stays one
    /// line: `respond` is at clippy's length limit.
    fn respond_analysis(&self, request: &Request<Vec<u8>>) -> Reply {
        let (method, body) = (request.method(), request.body());
        let query = request.uri().query().unwrap_or("");
        match request.uri().path() {
            "/api/analysis" => match *method {
                Method::GET => json_or_error(self.analysis(query)),
                Method::POST => json_or_error(self.start_analysis(body)),
                Method::DELETE => json_or_error(self.delete_diagram(query)),
                _ => not_allowed(
                    "GET, GET ?at=<commit>, POST {\"kind\": ...}, or DELETE ?diagram=<id>",
                ),
            },
            "/api/analysis/update" => on(
                method,
                &Method::POST,
                "POST {\"diagram\": ...}, or with no body for every diagram",
                || self.update_analysis(body),
            ),
            "/api/analysis/start-over" => on(method, &Method::POST, "POST with no body", || {
                self.start_analysis_over()
            }),
            "/api/analysis/check" => on(method, &Method::POST, "POST with no body", || {
                self.check_analysis()
            }),
            _ => not_found(),
        }
    }

    /// The replies to the routes under `/api/agents/`, as [`Site::respond`] gives them: a new
    /// agent scan, and the models agents offer.
    fn respond_agents(&self, path: &str, method: &Method, body: &[u8]) -> Reply {
        match path {
            "/api/agents/rescan" => match *method {
                Method::POST => {
                    self.agents.rescan();
                    // An agent found again may be another version, with other models.
                    self.models.rescan();
                    // hippius-mem is looked for on the same path. A set up under way checks
                    // it again when it ends.
                    match self.memory.check() {
                        Ok(()) | Err(Error::MemorySetupRunning) => {
                            reply(StatusCode::OK, "application/json", self.settings())
                        }
                        Err(error) => json_or_error(Err(error)),
                    }
                }
                _ => not_allowed("POST with no body"),
            },
            "/api/agents/models" => on(
                method,
                &Method::POST,
                "POST {\"agents\": [...], \"customAgents\": [...]}",
                || self.agent_models(body),
            ),
            _ => not_found(),
        }
    }

    /// The replies to `/api/memory` and the routes under it, as [`Site::respond`] gives them: a
    /// memory, a recall, Refresh, a draft and a remember, a new check of hippius-mem and a trial
    /// vault's set up. Each answers at once with what is known, and the work runs in the
    /// background (`memory.rs`, and the draft run, `run.rs`).
    /// Takes the whole request so that dispatch stays one line: `respond` is at clippy's
    /// length limit.
    fn respond_memory(&self, request: &Request<Vec<u8>>) -> Reply {
        let method = request.method();
        let query = request.uri().query().unwrap_or("");
        match request.uri().path() {
            "/api/memory" => on(method, &Method::GET, "GET ?id=mem_...", || {
                self.memory_detail(query)
            }),
            "/api/memory/recall" => on(
                method,
                &Method::GET,
                "GET ?path=<path>&node=<node label>, ?run=R1, or ?text=<query>",
                || self.memory_recall(query),
            ),
            "/api/memory/draft" => on(method, &Method::POST, "POST {\"note\": \"N1\"}", || {
                self.memory_draft(request.body())
            }),
            "/api/memory/remember" => on(
                method,
                &Method::POST,
                "POST {\"note\": \"N1\", \"noteType\": ..., \"summary\": ..., \"body\": ..., \
                     \"scope\": \"repo\" or \"global\"}",
                || self.memory_remember(request.body(), again(request)),
            ),
            "/api/memory/refresh" => on(method, &Method::POST, "POST with no body", || {
                self.memory_refresh(again(request))
            }),
            "/api/memory/check" => on(method, &Method::POST, "POST with no body", || {
                self.memory.check().map(|()| self.settings())
            }),
            "/api/memory/setup" => on(method, &Method::POST, "POST with no body", || {
                self.memory.setup().map(|()| self.settings())
            }),
            "/api/memory/upgrade" => on(
                method,
                &Method::POST,
                "POST {\"bucket\": ..., \"accessKeyId\": ..., \"secretAccessKey\": ...}",
                || self.memory_upgrade_s3(request.body()),
            ),
            "/api/memory/join" => on(method, &Method::POST, "POST {\"bundle\": ...}", || {
                self.memory_join_bundle(request.body())
            }),
            _ => not_found(),
        }
    }

    /// The recall for the open file (`?path=`, with the selected node's label as `?node=`), for
    /// the thread that ends with a run (`?run=`): its prompt and changed paths, or for a text
    /// (`?text=`), a draft's summary, which the Remember dialog checks for duplicates.
    fn memory_recall(&self, query: &str) -> Result<Vec<u8>> {
        if let Some(text) = query_value(query, "text") {
            if text.trim().is_empty() {
                return Err(Error::BadRequest(
                    "expected ?text=<a query that is not blank>".to_owned(),
                ));
            }
            self.repo()?;
            return Ok(to_json(&self.memory.recall_run(text)?));
        }
        if let Some(run) = query_value(query, "run") {
            // The runner holds no lock once this returns: memory is never waited on with a
            // run's lock held.
            let text = self.runner()?.recall_query(&run)?;
            return Ok(to_json(&self.memory.recall_run(text)?));
        }
        let path = query_value(query, "path").ok_or_else(|| {
            Error::BadRequest(
                "expected ?path=<percent-encoded path>, ?run=<run id> or ?text=<query>".to_owned(),
            )
        })?;
        self.repo()?.check_path(&path)?;
        let node = query_value(query, "node").filter(|label| !label.is_empty());
        Ok(to_json(&self.memory.recall_file(&path, node.as_deref())?))
    }

    /// Memory `?id=` whole, with its history.
    fn memory_detail(&self, query: &str) -> Result<Vec<u8>> {
        self.repo()?;
        let id = query_value(query, "id")
            .ok_or_else(|| Error::BadRequest("expected ?id=mem_...".to_owned()))?;
        Ok(to_json(&self.memory.detail(MemoryId::parse(&id)?)?))
    }

    fn memory_refresh(&self, again: bool) -> Result<Vec<u8>> {
        self.repo()?;
        Ok(to_json(&self.memory.refresh(again)?))
    }

    /// The reply to `POST /api/memory/draft` (docs/review-assist.md, "Postil writes memory"):
    /// starts a draft run in the thread the note was sent in ([`Runner::draft`]), with the
    /// settings' choice for the agent that ran its latest turn should a fresh one start; or,
    /// when the note was never sent or its thread ended, the note's text alone, and no run.
    fn memory_draft(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: DraftRequest = parse_body(body, Error::BadRequest)?;
        let (repo, runner) = self.repo_and_runner()?;
        let source = notes::draft_source(&repo, &request.note)?;
        let tip = match &source.run {
            Some(run) => runner.thread_tip(run)?,
            None => None,
        };
        let Some(of) = tip else {
            return Ok(to_json(&DraftReply::Fallback { body: source.body }));
        };
        let agent = self
            .current_settings()
            .chosen_agent(&runner.agent_of(&of)?)?;
        let run = runner.draft(&of, agent, &source.quoted)?;
        Ok(to_json(&DraftReply::Run {
            run,
            fallback: source.body,
        }))
    }

    /// The reply to `POST /api/memory/remember`: the write, checked here and then queued for
    /// the memory thread ([`Memory::remember`]), as far as it is known.
    fn memory_remember(&self, body: &[u8], again: bool) -> Result<Vec<u8>> {
        let request: RememberRequest = parse_body(body, Error::BadRequest)?;
        let repo = self.repo()?;
        let job = request.into_job(&repo)?;
        Ok(to_json(&self.memory.remember(job, again)?))
    }

    fn memory_upgrade_s3(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: UpgradeS3Request = parse_body(body, Error::BadRequest)?;
        self.memory.upgrade_s3(request)?;
        Ok(self.settings())
    }

    fn memory_join_bundle(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: JoinBundleBody = parse_body(body, Error::BadRequest)?;
        self.memory.join_bundle(request.bundle)?;
        Ok(self.settings())
    }

    /// The replies to `/api/thread` and the routes under it, as [`Site::respond`] gives them:
    /// a thread's record, and ending it.
    fn respond_thread(&self, path: &str, method: &Method, query: &str, body: &[u8]) -> Reply {
        match path {
            "/api/thread" => match *method {
                Method::GET => match query_value(query, "id") {
                    Some(id) => json_or_error(
                        self.runner()
                            .and_then(|runner| runner.thread_view(&id))
                            .map(|thread| to_json(&thread)),
                    ),
                    None => bad_request("expected ?id=<the thread's first run>"),
                },
                _ => not_allowed("GET ?id=R1"),
            },
            "/api/thread/apply" => on(method, &Method::POST, "POST", || self.apply_thread(body)),
            "/api/thread/discard" => on(method, &Method::POST, "POST", || {
                self.on_thread(body, |runner, thread| {
                    runner.end_thread(thread, Ending::Discard)
                })
            }),
            "/api/thread/pr" => on(method, &Method::POST, "POST", || {
                self.on_thread(body, Runner::open_pull_request)
            }),
            "/api/thread/pr/state" => on(method, &Method::POST, "POST", || {
                self.on_thread(body, Runner::check_pull_request)
            }),
            "/api/thread/pr/push" => on(method, &Method::POST, "POST", || {
                self.on_thread(body, Runner::push_pull_request)
            }),
            "/api/thread/pr/ready" => on(method, &Method::POST, "POST", || {
                self.on_thread(body, Runner::ready_pull_request)
            }),
            "/api/thread/pr/merge" => on(method, &Method::POST, "POST", || {
                self.merge_pull_request(body)
            }),
            "/api/thread/fix-ci" => on(method, &Method::POST, "POST", || {
                self.fix_pull_request_ci(body)
            }),
            "/api/thread/address-comments" => on(method, &Method::POST, "POST", || {
                self.address_pr_comments(body)
            }),
            _ => not_found(),
        }
    }

    /// The replies to `/api/run` and the routes under it, as [`Site::respond`] gives them.
    fn respond_run(&self, path: &str, method: &Method, query: &str, body: &[u8]) -> Reply {
        match path {
            "/api/run" => match *method {
                Method::GET => json_or_error(self.run_view(query)),
                Method::POST => json_or_error(self.send_run(body)),
                _ => not_allowed(
                    "GET the latest run (?after=<entries seen>) or one run (?id=R1), or POST a \
                     new one",
                ),
            },
            "/api/run/preview" => match *method {
                Method::GET => match query_value(query, "notes") {
                    Some(ids) => {
                        let agent = query_value(query, "agent");
                        json_or_error(self.preview_run(&ids, agent.as_deref()))
                    }
                    None => bad_request("expected ?notes=N1,N2"),
                },
                _ => not_allowed("GET ?notes=N1,N2"),
            },
            "/api/run/changes" => on(method, &Method::GET, "GET", || self.changes(query)),
            "/api/run/cancel" => on(method, &Method::POST, "POST", || self.cancel_run(body)),
            "/api/run/permission" => on(method, &Method::POST, "POST", || {
                self.answer_permission(body)
            }),
            "/api/run/question" => on(method, &Method::POST, "POST", || self.answer_question(body)),
            "/api/run/review" => on(method, &Method::POST, "POST", || self.review_run(body)),
            "/api/run/follow" => on(method, &Method::POST, "POST", || self.follow_up(body)),
            "/api/run/ask" => on(method, &Method::POST, "POST {\"note\": {...}}", || {
                self.ask(body)
            }),
            "/api/run/uncommitted" => on(
                method,
                &Method::GET,
                "GET, with ?file=<path> for a file",
                || self.uncommitted(query),
            ),
            _ => not_found(),
        }
    }

    /// The reply to `GET /api/layout`: the pane widths and their limits.
    fn layout(&self) -> Vec<u8> {
        let layout = self
            .layout_file
            .as_deref()
            .map_or_else(Layout::default, layout::load);
        to_json(&LayoutView {
            layout,
            defaults: Layout::default(),
            limits: LayoutLimits {
                sidebar: [*layout::SIDEBAR.start(), *layout::SIDEBAR.end()],
                tray: [*layout::TRAY.start(), *layout::TRAY.end()],
                map: [*layout::MAP.start(), *layout::MAP.end()],
            },
        })
    }

    /// The reply to `PUT /api/layout`: saves the widths in the body and answers `{}`; the
    /// page already holds what it sent.
    fn save_layout(&self, body: &[u8]) -> Result<Vec<u8>> {
        let layout: RawLayout = serde_json::from_slice(body)
            .map_err(|error| Error::BadRequest(format!("unreadable layout: {error}")))?;
        let file = self.layout_file.as_deref().ok_or(Error::NoHome)?;
        // Checked here, not by serde: a serde error would carry a line and column and the
        // "unreadable layout" prefix, and the page shows this message as it is.
        let layout = Layout::try_from(layout).map_err(Error::BadRequest)?;
        layout::save(file, &layout)?;
        Ok(b"{}".to_vec())
    }

    /// The open project's repository and its runner, read together: two separate reads could
    /// straddle a switch of project and pair one project's repository with another's runner.
    fn repo_and_runner(&self) -> Result<(Arc<Repo>, Arc<Runner>)> {
        self.open_project(|project| (Arc::clone(&project.repo), Arc::clone(&project.runner)))
    }

    /// Where `gh` is, and the search path it runs with; waits for the agent scan.
    fn gh(&self) -> Result<(PathBuf, OsString)> {
        let search_path = self.agents.wait();
        let gh = agents::find_program("gh", &search_path).ok_or(Error::NoGh)?;
        Ok((gh, search_path))
    }

    /// The open project's runner.
    fn runner(&self) -> Result<Arc<Runner>> {
        self.open_project(|project| Arc::clone(&project.runner))
    }

    /// The reply to `GET /api/runs`: every run's id, the live ones with their threads, and a
    /// lightweight summary `index` for building the sidebar's Work Tree without fetching full logs.
    fn runs(&self) -> Result<Vec<u8>> {
        let runner = self.runner()?;
        let index = runner.index()?;
        let ids: Vec<&str> = index.iter().map(|entry| entry.id.as_str()).collect();
        let live: Vec<_> = runner
            .live()
            .into_iter()
            .map(|(id, thread)| serde_json::json!({ "id": id, "thread": thread }))
            .collect();
        Ok(to_json(&serde_json::json!({
            "runs": ids,
            "live": live,
            "index": index,
        })))
    }

    /// The reply to `GET /api/run`: with `?id=R2`, that run, else the latest run, or `null`
    /// when the project has none; either with its entries from number `?after=` on, without
    /// its notes and prompt unless that is 0.
    fn run_view(&self, query: &str) -> Result<Vec<u8>> {
        let runner = self.runner()?;
        let after = after_of(query)?;
        match query_value(query, "id") {
            Some(id) => Ok(to_json(&runner.view_of(&id, after)?)),
            None => Ok(to_json(&runner.view(after)?)),
        }
    }

    /// The reply to `POST /api/run/cancel`: stops the run in the body, and answers `{}`.
    fn cancel_run(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: CancelRun = parse_body(body, Error::BadRequest)?;
        self.runner()?.cancel(&request.run)?;
        Ok(b"{}".to_vec())
    }

    /// The reply to `GET /api/run/changes?from=R1&to=R3`: what runs `from` to `to` changed
    /// (`Runner::changes`). `to` is `from` when left out.
    fn changes(&self, query: &str) -> Result<Vec<u8>> {
        let from = query_value(query, "from")
            .ok_or_else(|| Error::BadRequest("expected ?from=<run id>".to_owned()))?;
        let to = query_value(query, "to").unwrap_or_else(|| from.clone());
        Ok(to_json(&self.runner()?.changes(&from, &to)?))
    }

    /// The reply to `POST /api/run`: sends the notes in the body to the agent, and answers
    /// `{}`. The page fetches the run (`GET /api/run`), as after every change.
    fn send_run(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: SendRun = parse_body(body, Error::BadRequest)?;
        let settings = self.current_settings();
        let agent = match &request.agent {
            Some(name) => settings.chosen_agent(name)?,
            None => settings.default_agent()?,
        };
        self.runner()?
            .send(agent, &request.notes, settings.team_memory())?;
        Ok(b"{}".to_vec())
    }

    /// The reply to `POST /api/run/ask` `{"note": {...}}`: asks the question in the body, a new
    /// note as `POST /api/notes` takes one, of the settings' agent, and returns every note, the
    /// ask last (`Runner::ask`). The page fetches the run, as after a send.
    fn ask(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: AskRun = parse_body(body, Error::InvalidNote)?;
        let settings = self.current_settings();
        let agent = settings.default_agent()?;
        let review = self
            .runner()?
            .ask(agent, request.note, settings.team_memory())?;
        Ok(to_json(&review))
    }

    /// The reply to `GET /api/run/uncommitted`, with `?file=<path>` for an ask on a file: the
    /// engineer's changes since the last commit, which a new thread does not see, and whether
    /// the file is among them, as the send step's preview says for its notes.
    fn uncommitted(&self, query: &str) -> Result<Vec<u8>> {
        let files: Vec<String> = query_value(query, "file").into_iter().collect();
        // Answers no-project as the other run routes do, before reading the working tree.
        let repo = self.repo()?;
        Ok(to_json(&uncommitted_among(&repo, &files)))
    }

    /// The reply to `GET /api/run/preview?notes=N1,N2[&agent=Claude]`.
    fn preview_run(&self, ids: &str, requested_agent: Option<&str>) -> Result<Vec<u8>> {
        let ids: Vec<String> = ids.split(',').map(str::to_owned).collect();
        let settings = self.current_settings();
        let memory = settings.team_memory();
        let agent = requested_agent
            .filter(|name| !name.trim().is_empty())
            .and_then(|name| settings.chosen_agent(name).ok())
            .or_else(|| settings.default_agent().ok())
            .map(|choice| choice.name);
        // One project's runner and repository: the prompt's files are looked up in the tree
        // they were read from, even if the project is switched meanwhile.
        let (repo, runner) = self.repo_and_runner()?;
        let prompt = runner.preview(&ids, memory, agent.as_deref())?;
        let uncommitted = uncommitted_among(&repo, &prompt.files);
        Ok(to_json(&PreviewView {
            prompt: prompt.text,
            files: prompt.files,
            uncommitted,
        }))
    }

    /// The reply to `POST /api/run/permission`.
    fn answer_permission(&self, body: &[u8]) -> Result<Vec<u8>> {
        let answer: AnswerPermission = parse_body(body, Error::BadRequest)?;
        self.runner()?
            .answer(&answer.run, answer.request, &answer.option)?;
        Ok(b"{}".to_vec())
    }

    /// The reply to `POST /api/run/review`: starts the reviewers the body picks on the run, or
    /// the settings' when it picks none, in order, and answers `{}`.
    fn review_run(&self, body: &[u8]) -> Result<Vec<u8>> {
        let review: ReviewRun = parse_body(body, Error::BadRequest)?;
        // Loaded once, so every reviewer is checked against the same revision of the file.
        let settings = self.current_settings();
        let reviewers = match &review.reviewers {
            Some(slots) if slots.is_empty() => {
                return Err(Error::BadRequest("pick at least one reviewer".to_owned()));
            }
            Some(slots) => settings.slot_choices(slots)?,
            None => settings.reviewer_choices()?,
        };
        self.runner()?
            .review(&review.of, reviewers, settings.team_memory())?;
        Ok(b"{}".to_vec())
    }

    /// The reply to `POST /api/run/follow`: sends the engineer's follow-up to the agent that
    /// ran the run it follows, and answers `{}`. The settings' choice for that agent is used
    /// only when a fresh agent starts; a kept one goes on with its own (`Runner::follow_up`).
    fn follow_up(&self, body: &[u8]) -> Result<Vec<u8>> {
        let follow: FollowRun = parse_body(body, Error::BadRequest)?;
        let runner = self.runner()?;
        let settings = self.current_settings();
        let agent = settings.chosen_agent(&runner.agent_of(&follow.of)?)?;
        runner.follow_up(&follow.of, agent, &follow.text, settings.team_memory())?;
        Ok(b"{}".to_vec())
    }

    /// The reply to `POST /api/thread/apply`: applies the thread in the body to the working
    /// tree, three-way if the body asks, and answers `{}`.
    fn apply_thread(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: ApplyThreadBody = parse_body(body, Error::BadRequest)?;
        let ending = if request.three_way {
            Ending::ApplyThreeWay
        } else {
            Ending::Apply
        };
        self.runner()?.end_thread(&request.thread, ending)?;
        Ok(b"{}".to_vec())
    }

    /// The reply to the `POST` routes under `/api/thread` whose body is the thread alone
    /// (`discard`, `pr`, `pr/state`, `pr/push`, `pr/ready`): does `act` on that thread with the
    /// open project's runner, and answers `{}`. A pull request's work is only started, and goes
    /// on after the reply: `GET /api/thread` shows it.
    fn on_thread(&self, body: &[u8], act: fn(&Arc<Runner>, &str) -> Result<()>) -> Result<Vec<u8>> {
        let request: ThreadBody = parse_body(body, Error::BadRequest)?;
        act(&self.runner()?, &request.thread)?;
        Ok(b"{}".to_vec())
    }

    fn merge_pull_request(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: MergeThreadPrBody = parse_body(body, Error::BadRequest)?;
        self.runner()?
            .merge_pull_request(&request.thread, request.method, request.cleanup)?;
        Ok(b"{}".to_vec())
    }

    fn fix_pull_request_ci(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: FixThreadCiBody = parse_body(body, Error::BadRequest)?;
        let settings = self.current_settings();
        self.runner()?
            .fix_pull_request_ci(&request.thread, &request.latest_run, &settings)?;
        Ok(b"{}".to_vec())
    }

    fn address_pr_comments(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: AddressPrCommentsBody = parse_body(body, Error::BadRequest)?;
        let settings = self.current_settings();
        self.runner()?
            .address_pr_comments(&request.latest_run, &request.comments, &settings)?;
        Ok(b"{}".to_vec())
    }

    /// The reply to `POST /api/run/question`.
    fn answer_question(&self, body: &[u8]) -> Result<Vec<u8>> {
        let answer: AnswerQuestion = parse_body(body, Error::BadRequest)?;
        self.runner()?
            .reply(&answer.run, answer.request, answer.content)?;
        Ok(b"{}".to_vec())
    }

    /// Loads `settings.json` with a [`FileStamp`] cache so repeated polls skip re-parsing; a
    /// file that cannot be used is not cached.
    fn load_settings_cached(&self, file: &Path) -> settings::Loaded {
        let stamp = match std::fs::metadata(file) {
            Ok(meta) => match FileStamp::of(&meta) {
                Some(stamp) => Some(stamp),
                None => return settings::load(file),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return settings::load(file),
        };
        {
            let guard = lock(&self.settings_cache);
            if let Some(cached) = guard.as_ref()
                && cached.stamp == stamp
            {
                return cached.loaded.clone();
            }
        }
        let loaded = settings::load(file);
        // A file that could not be used is read again each time: a fix to its mode or owner
        // changes neither its time nor its length, and a cached problem would outlast it.
        let cached = loaded.problem.is_none().then(|| SettingsCache {
            stamp,
            loaded: loaded.clone(),
        });
        *lock(&self.settings_cache) = cached;
        loaded
    }

    fn invalidate_settings_cache(&self) {
        *lock(&self.settings_cache) = None;
    }

    /// The settings in effect: the file's, or the defaults when it cannot be used or there is
    /// no configuration directory.
    fn current_settings(&self) -> Settings {
        self.settings_file
            .as_deref()
            .map_or_else(Settings::default, |file| {
                self.load_settings_cached(file).settings
            })
    }

    /// The reply to `GET /api/settings`, and to every request that changes them: the
    /// settings in effect, why the file is not used if it is not, and the agents.
    fn settings(&self) -> Vec<u8> {
        let (loaded, file) = match &self.settings_file {
            Some(file) => (
                self.load_settings_cached(file),
                Some(file.to_string_lossy().into_owned()),
            ),
            None => (
                settings::Loaded {
                    settings: Settings::default(),
                    problem: Some(format!("settings are off: {}", Error::NoHome)),
                    revision: String::new(),
                    first_run: false,
                },
                None,
            ),
        };
        let search_path = self.agents.path();
        let agents = search_path
            .as_deref()
            .map(|path| agent_views(&loaded.settings, &self.agents, path));
        let tools = search_path
            .as_deref()
            .map(|path| tools_view(&self.agents, path));
        let memory_status = self.memory.status();
        let memory_ready = matches!(memory_status.state, Some(memory::State::Ready { .. }));
        let resolved_settings = loaded.settings.with_resolved_memory(memory_ready);
        to_json(&SettingsView {
            settings: &resolved_settings,
            problem: loaded.problem,
            revision: loaded.revision,
            file,
            first_run: loaded.first_run,
            agents,
            memory: MemoryView::from(memory_status),
            tools,
            font_sizes: [*settings::FONT_SIZES.start(), *settings::FONT_SIZES.end()],
            tab_widths: settings::TAB_WIDTHS,
        })
    }

    /// The reply to `PUT /api/settings`: checks and saves the settings in the body, if the
    /// file is still at the revision the body names.
    fn save_settings(&self, body: &[u8]) -> Result<Vec<u8>> {
        let _saving = lock(&self.settings_lock);
        let request: SaveSettings = parse_body(body, Error::InvalidSettings)?;
        let file = self.settings_file.as_deref().ok_or(Error::NoHome)?;
        // Checked here, not by serde, for the same reason as `save_layout`.
        let settings = Settings::try_from(request.settings).map_err(Error::InvalidSettings)?;
        // Only turning it on is refused, so a hippius-mem removed later does not block every
        // other change. The state is the latest check's, never waited for: a check can take
        // seconds, and the dialog offers the switch only once it is ready.
        if settings.team_memory() == TeamMemory::On
            && self.current_settings().team_memory() != TeamMemory::On
        {
            let state = self.memory.state();
            if let Some(problem) = memory::not_ready(state.as_ref()) {
                return Err(Error::MemoryNotReady(problem));
            }
        }
        // Read again whatever came of it: a save refused as changed or locked found the file
        // other than the cache had it.
        let saved = settings::save(file, &settings, &request.revision);
        self.invalidate_settings_cache();
        saved?;
        self.hub.wake_scheduler();
        Ok(self.settings())
    }

    /// The reply to `POST /api/settings/reset`: writes the defaults over the file, if it is
    /// still at the revision the body names.
    fn reset_settings(&self, body: &[u8]) -> Result<Vec<u8>> {
        let _saving = lock(&self.settings_lock);
        let request: ResetSettings = parse_body(body, Error::InvalidSettings)?;
        let file = self.settings_file.as_deref().ok_or(Error::NoHome)?;
        let reset = settings::reset(file, &request.revision);
        self.invalidate_settings_cache();
        reset?;
        // The defaults may change Autopilot's schedule, as a save may.
        self.hub.wake_scheduler();
        Ok(self.settings())
    }

    /// The reply to `POST /api/agents/models`: what each agent in the body reports it offers,
    /// probing the ones not asked yet in the background (`models.rs`). Never waits for a
    /// probe. A built-in agent is reported loading while the agent scan runs, and failed when
    /// it is not installed, without starting it.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when the body names an agent that is neither built in nor a
    /// custom agent of the body or the settings, or a custom agent whose command breaks the
    /// settings' rule.
    fn agent_models(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: ModelsRequest = parse_body(body, Error::BadRequest)?;
        let settings = self.current_settings();
        let mut models = BTreeMap::new();
        let mut probed: Vec<(String, String)> = Vec::new();
        for name in request.agents {
            if let Some(agent) = agents::built_in(&name) {
                let report = match self.agents.find_program(agent.program) {
                    agents::ProgramLookup::Scanning => ModelReport::Loading,
                    agents::ProgramLookup::Missing => ModelReport::Failed {
                        error: format!("{name} is not installed"),
                    },
                    agents::ProgramLookup::Found(_) => {
                        probed.push((name, agent.command.to_owned()));
                        continue;
                    }
                };
                models.insert(name, report);
                continue;
            }
            let draft = request
                .custom_agents
                .iter()
                .find(|agent| agent.name == name)
                .map(|agent| agent.command.as_str());
            let command = draft
                .or_else(|| settings.custom_command(&name))
                .ok_or_else(|| Error::BadRequest(format!("there is no agent called {name:?}")))?
                .to_owned();
            settings::check_agent_command(&name, &command).map_err(Error::BadRequest)?;
            probed.push((name, command));
        }
        let commands: Vec<&str> = probed.iter().map(|(_, command)| command.as_str()).collect();
        let reports = self.models.query(&commands);
        models.extend(probed.into_iter().map(|(name, _)| name).zip(reports));
        let loading = models
            .values()
            .any(|report| matches!(report, ModelReport::Loading));
        Ok(to_json(&ModelsView { loading, models }))
    }

    /// The reply to `GET /api/usage` and `POST /api/usage/refresh`.
    fn usage_view(&self, query: &str, fetch: QuotaFetch) -> Result<Vec<u8>> {
        let (project_name, project_root) = self
            .open_project(|project| {
                let root = project.repo.root().to_string_lossy().into_owned();
                (project.repo.name(), root)
            })
            .ok()
            .unzip();
        let has_project = project_root.is_some();

        let requested_scope = match query_value(query, "scope") {
            Some(value) => Scope::parse(&value).ok_or_else(|| {
                Error::BadRequest(format!("scope={value:?}: expected project or all"))
            })?,
            None => Scope::Project,
        };
        // With no project open, "this project" selects nothing: report every project.
        let scope = if has_project {
            requested_scope
        } else {
            Scope::All
        };
        let range = match query_value(query, "range") {
            Some(value) => Range::parse(&value).ok_or_else(|| {
                Error::BadRequest(format!("range={value:?}: expected 24h, 7d, 30d or all"))
            })?,
            None => Range::SevenDays,
        };

        let records = match self.usage_file.as_deref() {
            Some(file) => self
                .read_ledger_cached(file)
                .map_err(|source| Error::ReadUsage {
                    path: file.to_owned(),
                    source,
                })?,
            None => Arc::from([]),
        };
        let settings = self.current_settings();
        let (cli_records, scanning_sessions) = self.sessions.query(fetch);
        let only_repo = match scope {
            Scope::Project => project_root.as_deref(),
            Scope::All => None,
        };
        let (summary, mut activities) = ledger::aggregate(
            records.iter().chain(cli_records.iter()),
            only_repo,
            range,
            now_secs(),
        );
        let ledger_file = self
            .usage_file
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());

        // `None` while the agent scan runs.
        let agents = self
            .agents
            .path()
            .map(|search_path| self.usage_agents(&settings, &search_path, &mut activities, fetch));
        let polling = scanning_sessions
            || agents
                .iter()
                .flatten()
                .any(|agent| agent.quota.status == QuotaStatus::Loading);
        Ok(to_json(&UsageView {
            scope,
            has_project,
            project_name,
            range,
            scanning: agents.is_none(),
            polling,
            ledger_file,
            summary,
            agents,
        }))
    }

    /// Reads `usage.jsonl` with an `(dev, ino, parsed_offset, mtime)` cache and safe
    /// incremental tailing so repeated usage polls and appended runs avoid re-parsing the full
    /// history without duplicating records or skipping partial lines.
    fn read_ledger_cached(&self, file: &Path) -> std::io::Result<Arc<[ledger::LedgerRecord]>> {
        use std::os::unix::fs::MetadataExt;
        let meta = match std::fs::metadata(file) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                *lock(&self.ledger_cache) = None;
                return Ok(Arc::from([]));
            }
            Err(error) => return Err(error),
        };
        let modified = meta.modified().ok();
        let len = meta.len();
        let dev = meta.dev();
        let ino = meta.ino();
        let tail_base = {
            let guard = lock(&self.ledger_cache);
            if let Some(cached) = guard.as_ref()
                && cached.dev == dev
                && cached.ino == ino
            {
                if cached.seen_len == len && cached.modified == modified {
                    return Ok(Arc::clone(&cached.records));
                }
                // Only tail incrementally when the file grew: a same-length in-place edit
                // with a new `mtime` (or truncation) falls through to a full re-read from 0.
                if len > cached.seen_len {
                    Some((cached.parsed_offset, Arc::clone(&cached.records)))
                } else {
                    None
                }
            } else {
                None
            }
        };
        let tailed = match tail_base {
            Some((offset, prev)) => {
                ledger::read_tail(file, offset, (dev, ino))?.map(|chunk| (prev, chunk))
            }
            None => None,
        };
        // Replaced or truncated since it was last read, or never read: read whole.
        let (prev, chunk) = match tailed {
            Some(tailed) => tailed,
            None => match ledger::read_all(file) {
                Ok(chunk) => (Arc::from([]), chunk),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    *lock(&self.ledger_cache) = None;
                    return Ok(Arc::from([]));
                }
                Err(error) => return Err(error),
            },
        };
        let records = if chunk.records.is_empty() {
            prev
        } else if prev.is_empty() {
            Arc::from(chunk.records)
        } else {
            let mut combined = Vec::with_capacity(prev.len() + chunk.records.len());
            combined.extend_from_slice(&prev);
            combined.extend(chunk.records);
            Arc::from(combined)
        };
        *lock(&self.ledger_cache) = Some(LedgerCache {
            modified: chunk.modified,
            seen_len: chunk.len,
            parsed_offset: chunk.parsed_offset,
            dev: chunk.dev,
            ino: chunk.ino,
            records: Arc::clone(&records),
        });
        Ok(records)
    }

    fn usage_agents(
        &self,
        settings: &Settings,
        search_path: &OsStr,
        activities: &mut BTreeMap<String, AgentActivity>,
        fetch: QuotaFetch,
    ) -> Vec<UsageAgentView> {
        let find = |program: &str| {
            find_cached_program(&self.agents, program, search_path)
                .map(|path| path.to_string_lossy().into_owned())
        };
        let mut entries: Vec<(String, bool, Option<String>)> = Vec::new();
        for agent in BUILT_IN {
            let found = find(agent.program);
            if found.is_some() || activities.contains_key(agent.name) {
                entries.push((agent.name.to_owned(), true, found));
            }
        }
        for agent in settings.custom_agents() {
            let found = agents::program_of(&agent.command).and_then(find);
            if found.is_some() || activities.contains_key(&agent.name) {
                entries.push((agent.name.clone(), false, found));
            }
        }
        // Any historical agent removed from settings that still has activity in this window.
        for name in activities.keys() {
            if !entries.iter().any(|(existing, _, _)| existing == name) {
                entries.push((name.clone(), false, None));
            }
        }

        // Only an installed built-in agent has a provider quota source to probe.
        let probe_names: Vec<&str> = entries
            .iter()
            .filter(|(_, built_in, found)| *built_in && found.is_some())
            .map(|(name, _, _)| name.as_str())
            .collect();
        let mut quotas = self.quotas.query(&probe_names, search_path, fetch);

        entries
            .into_iter()
            .map(|(name, built_in, found)| {
                let enabled = settings.is_enabled(&name);
                let quota = match quotas.remove(&name) {
                    Some(quota) => quota,
                    None if built_in => QuotaReport::unavailable("Not installed on PATH"),
                    None => QuotaReport::unavailable("Custom agent — no provider quota source"),
                };
                let activity = activities.remove(&name).unwrap_or_default();
                UsageAgentView {
                    name,
                    built_in,
                    found,
                    enabled,
                    quota,
                    activity,
                }
            })
            .collect()
    }
}

impl std::fmt::Debug for Site {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The rest is left out: locks, caches, and `signals`, closures with no `Debug`.
        f.debug_struct("Site")
            .field("project", &self.project)
            .field("highlighter", &self.highlighter)
            .field("bench", &self.bench)
            .field("recent_file", &self.recent_file)
            .field("settings_file", &self.settings_file)
            .field("layout_file", &self.layout_file)
            .field("usage_file", &self.usage_file)
            .field("agents", &self.agents)
            .field("quotas", &self.quotas)
            .field("sessions", &self.sessions)
            .field("models", &self.models)
            .field("memory", &self.memory)
            .finish_non_exhaustive()
    }
}

// The request thread drops the site on `Job::Close`, while the event loop still runs. The
// event loop exits on `AppEvent::SiteClosed`, or at `QUIT_WAIT` without it. A runner whose
// agent is still starting is also held by its start thread, so dropping the project alone
// would not stop that agent: the site stops it here, so a quit that closes the site in time
// leaves no agent behind.
impl Site {
    /// Whether [`Site::shutdown`] has begun.
    fn is_closing(&self) -> bool {
        self.closing.load(Ordering::Acquire)
    }

    /// Stops what the site started: the Hub's scheduler, every project's runner (and so its
    /// agents), the model probes and the memory server. Called when the window closes, not
    /// left to the last `Arc`'s drop: a background service holding the site for a moment
    /// (the Hub's scheduler draining Autopilot's queue) would otherwise drop it after the app
    /// has exited, and the agents would outlive it. A launch Autopilot has under way is not
    /// waited for (it may be fetching a pull request over a slow network): once `closing` is
    /// set no project is opened for it ([`Site::runner_for_repo`]), and a runner closed here
    /// starts no run. Runs once; later calls, and the drop, do nothing.
    pub(crate) fn shutdown(&self) {
        if self.closing.swap(true, Ordering::AcqRel) {
            return;
        }
        self.hub.stop_scheduler();
        // Taken first, so the write lock is not held while the runner stops its agents.
        let open = self
            .project
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(project) = open {
            project.close();
        }
        let bg: Vec<Project> = lock(&self.background_projects)
            .drain()
            .map(|(_, p)| p)
            .collect();
        for project in bg {
            project.close();
        }
        self.plans.clear_all_active_runs();
        // A model probe's agent would otherwise run on until its timeout.
        self.models.close();
        // The memory server, a process of its own, would otherwise outlive the window.
        self.memory.close();
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Looks up `program` in `agents`'s per-scan cache, falling back to the snapshotted
/// `search_path` if a concurrent `rescan()` started mid-request.
fn find_cached_program(
    agents: &agents::Scanner,
    program: &str,
    search_path: &OsStr,
) -> Option<PathBuf> {
    match agents.find_program(program) {
        agents::ProgramLookup::Found(path) => Some(path),
        agents::ProgramLookup::Missing => None,
        agents::ProgramLookup::Scanning => agents::find_program(program, search_path),
    }
}

/// The built-in agents, then the custom ones, each with where its program was found on
/// `agents`'s cached search path.
fn agent_views<'a>(
    settings: &'a Settings,
    agents: &agents::Scanner,
    search_path: &OsStr,
) -> Vec<AgentView<'a>> {
    let found = |program: Option<&str>| {
        program
            .and_then(|program| find_cached_program(agents, program, search_path))
            .map(|path| path.to_string_lossy().into_owned())
    };
    let built_in = BUILT_IN.iter().map(|agent| AgentView {
        name: agent.name,
        command: agent.command,
        built_in: true,
        found: found(Some(agent.program)),
    });
    let custom = settings.custom_agents().iter().map(|agent| AgentView {
        name: &agent.name,
        command: &agent.command,
        built_in: false,
        found: found(agents::program_of(&agent.command)),
    });
    built_in.chain(custom).collect()
}

/// Where external tools Postil relies on live on `agents`'s cached search path: `git` for
/// repositories, `npx` for the Claude and Codex adapters, and `gh` for optional draft pull
/// requests.
fn tools_view(agents: &agents::Scanner, search_path: &OsStr) -> ToolsView {
    let find = |program| {
        find_cached_program(agents, program, search_path)
            .map(|path| path.to_string_lossy().into_owned())
    };
    ToolsView {
        git: find("git"),
        npx: find("npx"),
        gh: find("gh"),
    }
}

/// The `after` of `GET /api/run?after=N`: the number of entries the page has; 0 without it.
fn after_of(query: &str) -> Result<usize> {
    query_value(query, "after").map_or(Ok(0), |after| {
        after.parse().map_err(|_| {
            Error::BadRequest(format!("after={after:?}: expected a number of entries"))
        })
    })
}

/// The engineer's changes since the last commit, and which of `files` are among them.
fn uncommitted_among(repo: &Repo, files: &[String]) -> UncommittedView {
    // One `git status` each time the send step reads the prompt or an ask opens, on the
    // request thread: as long as `git status` in a terminal ([`Repo::uncommitted`]). One
    // that fails costs the warning, not the prompt or the question.
    let (entries, uncommitted_error) = match repo.uncommitted() {
        Ok(entries) => (Some(entries), None),
        Err(error) => (None, Some(error_chain(&error))),
    };
    // A rename's source too: a noted file renamed away is in the agent's copy as it was.
    let uncommitted_paths: Vec<&String> = entries
        .iter()
        .flatten()
        .flat_map(|(path, source)| std::iter::once(path).chain(source))
        .collect();
    // A path ending in `/` is an untracked folder: every noted file in it is one the
    // agent's copy lacks.
    let is_uncommitted = |file: &String| {
        uncommitted_paths
            .iter()
            .any(|path| *path == file || (path.ends_with('/') && file.starts_with(*path)))
    };
    let uncommitted_noted = files
        .iter()
        .filter(|file| is_uncommitted(file))
        .cloned()
        .collect();
    UncommittedView {
        uncommitted: entries.as_ref().map(Vec::len),
        uncommitted_noted,
        uncommitted_error,
    }
}

#[cfg(test)]
pub(crate) mod tests;
