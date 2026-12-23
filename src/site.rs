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
mod cache;
mod http;
mod hub_routes;
mod image_routes;
mod issue_routes;
mod plan_routes;
mod run_routes;
mod update_routes;
mod views;

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use serde::Serialize;
use wry::http::{Method, Request, StatusCode};

#[cfg(test)]
use self::cache::FILE_CACHE_CAP;
use self::cache::{
    FILE_CACHE_MAX_ENTRY_BYTES, FileCache, HighlightCache, LedgerCache, NotesCache, SettingsCache,
};
pub(crate) use self::http::{Reply, page_asset, reply};
use self::http::{
    again, bad_request, json_or_error, not_allowed, not_found, on, parse_body, query_param,
    query_value, required, to_json,
};
use self::hub_routes::triages_with_memory;
use self::views::{
    AgentView, CheckView, DraftReply, DraftRequest, EditNote, FileView, FolderRequest,
    HighlightBatchBody, HighlightBody, HighlightView, JoinBundleBody, LiveRun, MAX_HIGHLIGHT_BATCH,
    MemoryView, ModelsRequest, ModelsView, OpenEditorBody, RecentProject, RepoInfo, ResetSettings,
    SaveSettings, SettingsView, ToolsView, UsageAgentView, UsageView,
};
use crate::agents::{self, BUILT_IN, Scanner};
use crate::analysis::{self, AnalysisJob, AnalyzeRequest, UpdateRequest, Verdict};
use crate::autopilot::AutopilotManager;
use crate::definitions::Definitions;
use crate::effort::EffortJob;
use crate::error::{Error, Result, error_chain};
use crate::files::config_dir;
use crate::folders::{self, SaveFolders};
use crate::highlight::{self, Highlighter};
use crate::hub::{HubManager, canonical_or_raw};
use crate::memory::{self, Memory, MemoryId, RememberRequest, UpgradeS3Request};
use crate::models::{ModelProber, ModelReport};
use crate::notes::{self, NewNote, Review};
use crate::plans::PlanManager;
use crate::recent;
use crate::repo::{FileStamp, Repo};
use crate::run::{PrChange, Runner, Signals, StartedUpdate};
#[cfg(test)]
use crate::settings::RawSettings;
use crate::settings::{self, Settings, TeamMemory};
use crate::sync::lock;
use crate::update::Updater;
use crate::usage::{
    ledger::{self, AgentActivity, Range, Scope},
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
        None => SessionScanner::with_cache(
            user_home,
            config
                .as_deref()
                .map(|dir| dir.join("usage-scan-cache.json")),
        ),
    };
    let site = Site::new(config.as_deref(), home.as_deref(), bench, agents, signals)
        .with_session_scanner(sessions);
    open_at_start(&site, dir, &settings)?;

    // A benchmark of a file that cannot be read would time an empty pane and report it as a
    // result. Fail here instead, before the window opens.
    if let Some(file) = bench {
        site.repo()?.read(file)?;
    }

    Ok((site, settings))
}

/// Makes the Hub follow the projects ([`Site::link_projects`]), then opens the project to open
/// at start ([`startup_repo`]). A folder named on the command line may be a new project, so it
/// is listed on the Hub when it is not ([`Site::watch_open_project`]); the last project,
/// reopened by itself, is one of those just linked.
fn open_at_start(site: &Site, dir: Option<&Path>, settings: &Settings) -> Result<()> {
    // Before the open, which writes the list of projects: a damaged one is made again first.
    site.link_projects();

    if let Some(repo) = startup_repo(dir, settings, site.recent_file.as_deref())? {
        site.open_with_settings(repo, LiveRun::Stop, Some(settings))?;
        if dir.is_some() {
            site.watch_open_project();
        }
    }
    Ok(())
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

/// The git directory the repository at `path` shares with every working tree of its clone.
fn clone_of(path: &str) -> Option<PathBuf> {
    Repo::open(Path::new(path)).ok()?.shared_git_dir()
}

/// How many projects the background pool keeps before it closes an idle one to make room.
/// Busy projects are never closed for room: the pool grows past this instead, since closing
/// one would kill the user's live runs.
const BACKGROUND_POOL: usize = 8;

/// How long a pipeline's next stage waits for a fresh reading of its agent's quota
/// ([`Site::stage_over_quota`]).
const QUOTA_WAIT: Duration = Duration::from_secs(20);

/// The routes that change something and read `?repo=<path>` to act in that repository's
/// runner, open or in the background ([`Site::watched_repo`]). Every other route that changes
/// something acts only on the open project, and [`Site::refuse_elsewhere`] refuses it another.
const REPO_ROUTES: &[&str] = &[
    "/api/lane/start",
    "/api/lane/resolve-conflicts",
    "/api/lane/gate/approve",
    "/api/lane/gate/revise",
    "/api/lane/retry",
    "/api/run/permission",
    "/api/run/question",
    "/api/run/cancel",
    "/api/thread/discard",
    "/api/thread/pr",
    "/api/thread/pr/state",
    "/api/thread/pr/push",
    "/api/thread/pr/ready",
    "/api/thread/pr/merge",
    "/api/thread/take-back-merge",
];

/// The routes that read runs or notes of the open project only: with `?repo=` naming another
/// repository they would answer with the open project's, by the same id (issue #376).
const OPEN_PROJECT_READS: &[&str] = &[
    "/api/run/preview",
    "/api/run/changes",
    "/api/run/contexts",
    "/api/run/uncommitted",
    "/api/thread/only-here",
];

/// Takes the least recently used idle project out of a full background pool, sealed against new
/// runs ([`Runner::seal_if_idle`]), for the caller to close once the pool's lock is released.
/// `None` when there is room, or when every project in it is busy.
fn evict_idle_when_full(bg: &mut std::collections::HashMap<PathBuf, Project>) -> Option<Project> {
    // A pipeline waiting at its gate is no run, but it keeps its project: closed, the gate
    // could not be answered here, and would no longer own its item in this process, so a
    // second pipeline could start for it.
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct WelcomeQuoteView {
    quote: Option<String>,
    author: Option<String>,
    live: bool,
    user_name: Option<String>,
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
    /// Serializes reads and writes of `recent.json` across the worker pool.
    recent_lock: Mutex<()>,
    highlighter: Highlighter,
    highlight_cache: Mutex<HighlightCache>,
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
    /// Background read-only AI issue evaluator (`hub/eval.rs`), independent of Autopilot.
    issue_eval: crate::hub::eval::IssueEvaluator,
    /// Serializes `process_autopilot_events` and `drain_pending_autopilot` across the Hub's
    /// sync threads and the page's workers, so the global and per-repo caps cannot be raced.
    /// Held across a launch, which may fetch a pull request with `gh` and open a worktree:
    /// counting and launching must be one step, and a launch is rare. A pause from the page
    /// does not wait for it: each launch reads the pause just before it starts, so one under
    /// way finishes and the rest of its batch is queued. Closing the window does not wait
    /// either ([`Site::shutdown`]), nor does the Hub's scheduler: its drain of the queue
    /// leaves a held lock for its next tick, as its thread also starts the syncs.
    autopilot_lock: Mutex<()>,
    /// The catch-up of the rules a save in this window turned on, and the evaluated issues
    /// that wait for Autopilot's lock ([`Site::catch_up_autopilot`]).
    autopilot_catch_up: Mutex<autopilot::CatchUp>,
    /// Whether a thread of Autopilot's is making room on the worktrees' disk, for the
    /// launches the disk holds ([`Site::autopilot_disk_block`]): one at a time.
    making_disk_room: Arc<AtomicBool>,
    /// The new issues agents are writing, by the id the page follows each with
    /// (`site/issue_routes.rs`). Shared with each run's end, which has no `Site`.
    issue_drafts: Arc<Mutex<std::collections::HashMap<String, issue_routes::IssueDraft>>>,
    /// Numbers the issue drafts.
    issue_draft_seq: AtomicU64,
    /// The app's own updates from GitHub's releases (`update.rs`).
    updater: Updater,
    /// Set by [`Site::shutdown`]: the background services then start nothing more.
    closing: AtomicBool,
    /// Weak self-handle set by [`Site::start_background_services`] so runners can ask the Site
    /// to reclaim disk space from sibling pooled repositories on the same volume.
    self_weak: std::sync::OnceLock<std::sync::Weak<Self>>,
    /// Tells the page a run changed, or the Hub did. The Hub's manager holds the Hub's, and
    /// each project's runner both.
    signals: Signals,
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

        // A test's site reaches neither GitHub nor the machine's code signing.
        #[cfg(not(test))]
        let tools = Box::new(crate::update::System::default());
        #[cfg(test)]
        let tools = Box::new(crate::update::NoTools);

        Self {
            updater: Updater::new(tools, config.map(|dir| dir.join("update.json"))),
            project: RwLock::new(None),
            background_projects: Mutex::new(std::collections::HashMap::new()),
            open_lock: Mutex::new(()),
            pool_uses: AtomicU64::new(0),
            settings_lock: Mutex::new(()),
            recent_lock: Mutex::new(()),
            highlighter: Highlighter::new(),
            highlight_cache: Mutex::new(HighlightCache::default()),
            bench: bench.map(str::to_owned),
            recent_file: config.map(|dir| dir.join("recent.json")),
            settings_file: config.map(|dir| dir.join(SETTINGS_FILE)),
            settings_cache: Mutex::new(None),
            layout_file: config.map(|dir| dir.join("layout.json")),
            usage_file: config.map(|dir| dir.join("usage.jsonl")),
            ledger_cache: Mutex::new(None),
            user_name: std::sync::OnceLock::new(),
            home: home.map(Path::to_owned),
            models: ModelProber::live(agents.clone()),
            memory,
            hub,
            plans,
            autopilot,
            issue_eval: crate::hub::eval::IssueEvaluator::new(),
            autopilot_lock: Mutex::new(()),
            autopilot_catch_up: Mutex::new(autopilot::CatchUp::default()),
            making_disk_room: Arc::new(AtomicBool::new(false)),
            issue_drafts: Arc::new(Mutex::new(std::collections::HashMap::new())),
            issue_draft_seq: AtomicU64::new(0),
            closing: AtomicBool::new(false),
            agents,
            quotas: QuotaPoller::live(),
            sessions: SessionScanner::disabled(),
            self_weak: std::sync::OnceLock::new(),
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
        drop(self.self_weak.set(Arc::downgrade(self)));

        // Wire cross-repo space reclamation onto any project already opened before
        // `start_background_services` ran (such as the initial startup repository).
        self.attach_space_reclaimer_to_existing();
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

        let weak_items = Arc::downgrade(self);
        self.hub
            .set_items_listener(Arc::new(move |repo_path, items, read_at| {
                if let Some(site) = weak_items.upgrade() {
                    site.follow_pull_drafts(repo_path, items, read_at);
                }
            }));

        let weak_evaluated = Arc::downgrade(self);
        self.hub.set_evaluated_listener(Arc::new(move |item| {
            if let Some(site) = weak_evaluated.upgrade() {
                site.consider_evaluated_issue(item);
            }
        }));

        let weak_pace = Arc::downgrade(self);
        let weak_mem = Arc::downgrade(self);
        let weak_tick = Arc::downgrade(self);
        self.hub.start_scheduler(
            Arc::new(move || {
                weak_pace.upgrade().map_or(
                    crate::hub::SyncPace {
                        interval_secs: 600,
                        autopilot: false,
                    },
                    |site| crate::hub::SyncPace::of(site.current_settings().autopilot()),
                )
            }),
            Arc::new(move || {
                weak_mem.upgrade().is_some_and(|site| {
                    triages_with_memory(&site.current_settings(), site.memory.is_ready())
                })
            }),
            Arc::new(move || {
                weak_tick.upgrade().is_some_and(|site| {
                    let pending_ap = site.drain_pending_autopilot();

                    // After the queue: what events planned takes the room first.
                    let catching_up = site.catch_up_autopilot();
                    let active_eval = site.tick_issue_evaluations();

                    catching_up || pending_ap || active_eval
                })
            }),
        );
    }

    fn handle_hub_events(&self, events: &[crate::hub::HubEvent], items: &[crate::hub::HubItem]) {
        // A sync that ends as the window closes neither fetches CI logs nor notifies.
        if self.is_closing() {
            return;
        }

        // Retire idle work items & linked plans for PRs/issues closed or merged on GitHub,
        // regardless of whether Autopilot is enabled.
        self.retire_closed_work(events);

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

        // Trigger a background issue evaluation check regardless of Autopilot state.
        if self.tick_issue_evaluations() {
            self.hub.wake_scheduler();
        }
    }

    /// Records in the threads of `repo_path`, and of the open project when that is another
    /// clone (whose threads the page shows), whether each of the pull requests in `items`, as
    /// the Hub read them in a read of GitHub started at `read_at`, is a draft
    /// ([`crate::thread::follow_drafts`]): marked ready, or back to draft, elsewhere than in the
    /// thread, its Work view offers what GitHub allows. A record that cannot be read or written
    /// keeps what it held, until the next fetch.
    pub(super) fn follow_pull_drafts(
        &self,
        repo_path: &str,
        items: &[crate::hub::HubItem],
        read_at: u64,
    ) {
        let drafts: Vec<(&str, bool)> = items
            .iter()
            .filter(|item| item.kind == crate::lane::WorkKind::PullRequest)
            .map(|item| (item.url.as_str(), item.is_draft))
            .collect();
        if drafts.is_empty() {
            return;
        }

        let read = self.hub.cached_repo(repo_path);
        if let Some(repo) = &read {
            drop(crate::thread::follow_drafts(repo, &drafts, Some(read_at)));
        }

        if let Ok(open) = self.repo()
            && read
                .as_ref()
                .is_none_or(|repo| repo.postil_dir() != open.postil_dir())
        {
            drop(crate::thread::follow_drafts(&open, &drafts, Some(read_at)));
        }
    }

    /// Retires idle work items and linked planning sessions for PRs merged/closed or issues
    /// closed externally on GitHub (reported by non-truncated Hub sync events).
    fn retire_closed_work(&self, events: &[crate::hub::HubEvent]) {
        use crate::hub::HubEventKind;
        use std::collections::HashMap;

        let mut by_repo: HashMap<&str, (Vec<u64>, Vec<u64>)> = HashMap::new();
        for ev in events {
            match ev.event_kind {
                HubEventKind::PrClosedOrMerged => {
                    by_repo
                        .entry(ev.repo_path.as_str())
                        .or_default()
                        .0
                        .push(ev.number);
                }
                HubEventKind::IssueClosed => {
                    by_repo
                        .entry(ev.repo_path.as_str())
                        .or_default()
                        .1
                        .push(ev.number);
                }
                _ => {}
            }
        }

        let mut retired_plans = 0;
        for (repo_path, (prs, issues)) in by_repo {
            if !issues.is_empty() {
                let still_open = self.hub.open_issue_numbers(Path::new(repo_path));
                retired_plans +=
                    self.plans
                        .retire_for_closed_issues(repo_path, &issues, still_open.as_ref());
            }

            if let Some(runner) = self.live_runner_at(Path::new(repo_path)) {
                for pr_num in &prs {
                    runner.retire_for_closed_pr_or_issues(Some(*pr_num), &[]);
                }

                if !issues.is_empty() {
                    runner.retire_for_closed_pr_or_issues(None, &issues);
                }
            }
        }

        if retired_plans > 0 {
            (self.signals.hub)();
        }
    }

    /// Called after a pull request merges inside Postil (or is confirmed merged via `gh pr view`):
    /// immediately prunes the PR and linked closing issues from the Hub cache, retires linked
    /// idle plans, and retires any sibling idle issue pipelines for discovered closing issues
    /// (honoring `skip_id` when `cleanup == false` or local cleanup failed).
    fn on_pr_merged(
        &self,
        repo_root: &Path,
        pr_number: Option<u64>,
        issue_numbers: &[u64],
        skip_id: Option<&str>,
    ) {
        let all_closed_issues = self
            .hub
            .prune_merged_pr(repo_root, pr_number, issue_numbers);
        if let Some(runner) = self.live_runner_at(repo_root) {
            runner.retire_for_closed_pr_or_issues_except(pr_number, &all_closed_issues, skip_id);
        }
        if !all_closed_issues.is_empty() {
            let still_open = self.hub.open_issue_numbers(repo_root);
            let repo_str = repo_root.to_string_lossy();
            let retired_plans = self.plans.retire_for_closed_issues(
                &repo_str,
                &all_closed_issues,
                still_open.as_ref(),
            );
            if retired_plans > 0 {
                (self.signals.hub)();
            }
        }
    }

    /// Called immediately after `Runner::open_pull_request` creates a draft pull request on
    /// GitHub: inserts the PR into the Hub cache right away (so Triage and the PR list update
    /// immediately) and triggers a background sync to hydrate full GitHub metadata and checks.
    fn on_pr_opened(&self, repo_root: &Path, opened: &crate::run::OpenedPullRequest) {
        if let Some(key) = self.hub.record_opened_pr(repo_root, opened) {
            let use_memory = triages_with_memory(&self.current_settings(), self.memory.is_ready());
            self.hub.sync_repo(&key, use_memory);
            self.hub.follow_pr(&key, &opened.number.to_string(), None);
        }
    }

    /// Resolves the first installed read-only agent for background Hub issue evaluation (`Fast`
    /// tier slots in order -> Analyzer -> Default), returning `None` when none is available or
    /// when the login-shell PATH scan has not finished yet.
    pub(super) fn issue_eval_agent(
        &self,
        settings: &Settings,
    ) -> Option<crate::agents::AgentChoice> {
        let path = self.agents.path()?;
        self.issue_eval_agent_on_path(settings, &path)
    }

    fn issue_eval_agent_on_path(
        &self,
        settings: &Settings,
        search_path: &std::ffi::OsStr,
    ) -> Option<crate::agents::AgentChoice> {
        let _ = self;
        settings
            .issue_evaluator_candidates()
            .into_iter()
            .find(|choice| agents::is_installed(choice, search_path))
            .map(|choice| settings.for_job(choice, EffortJob::Triage))
    }

    /// True when `agent_name`'s provider is currently over the configured quota pause threshold.
    fn issue_eval_over_quota(&self, settings: &Settings, agent_name: &str) -> bool {
        let threshold = f64::from(
            settings
                .autopilot()
                .quota_pause_threshold_percent
                .clamp(10, 100),
        );
        matches!(
            self.quotas.check_gate(&[agent_name], threshold),
            crate::usage::quota::QuotaGate::OverLimit { .. }
        )
    }

    /// Runs one tick of the background issue evaluator (independent of Autopilot on/off): picks
    /// the next stale open issue across selected repos when idle and below quota. Returns `true`
    /// while evaluations remain active or stale issues wait on cooldown so the scheduler re-checks.
    pub(super) fn tick_issue_evaluations(&self) -> bool {
        if self.is_closing() {
            return false;
        }

        let settings = self.current_settings();
        if !settings.lanes().auto_triage {
            return false;
        }

        // If startup PATH discovery is still in flight, keep the short Hub scheduler cadence so
        // open issues don't sleep for the full 5-minute sync interval before their first check.
        if self.agents.path().is_none() {
            return self.hub.has_open_issue_without_linked_pr();
        }

        let Some(agent) = self.issue_eval_agent(&settings) else {
            return false;
        };
        if self.issue_eval_over_quota(&settings, &agent.name) {
            return false;
        }

        let mut items = self.hub.open_issues_for_eval();
        self.attach_hub_pipelines(&mut items);
        items.retain(|item| !crate::hub::eval::issue_has_pr_or_active_work(item));
        if items.is_empty() {
            return self.issue_eval.has_active();
        }

        let interval_secs = u64::from(settings.lanes().issue_eval_interval_hours) * 3600;

        self.issue_eval.enqueue_background_if_idle(
            &items,
            interval_secs,
            crate::hub::eval::EvalContext {
                agent,
                hub: self.hub.clone(),
                agents: self.agents.clone(),
                notify: Arc::clone(&self.signals.hub),
            },
        )
    }

    /// Resolves the agent for a forced manual **Re-evaluate** click, failing fast with
    /// [`Error::Closing`] during shutdown or [`Error::BadRequest`] when no enabled and installed
    /// agent is available.
    pub(super) fn require_forced_eval_agent(
        &self,
        settings: &Settings,
    ) -> Result<crate::agents::AgentChoice> {
        if self.is_closing() {
            return Err(Error::Closing("the window"));
        }
        let search_path = self.agents.wait();
        self.issue_eval_agent_on_path(settings, &search_path)
            .ok_or_else(|| {
                Error::BadRequest(
                    "No enabled and installed AI agent is available to re-evaluate this item. \
                 Configure an agent in Settings → Agents."
                        .to_owned(),
                )
            })
    }

    /// Enqueues an urgent background AI evaluation for `item`.
    ///
    /// When `forced_agent` is `Some(agent)` (manual **Re-evaluate** click), enqueues immediately
    /// for both issues and pull requests and clears backoff. When `None` (automatic check on
    /// opening an issue), only stale open issues below quota are queued silently.
    pub(super) fn request_issue_evaluation(
        &self,
        item: &crate::hub::HubItem,
        forced_agent: Option<crate::agents::AgentChoice>,
    ) -> bool {
        self.ask_issue_evaluation(item, forced_agent, true)
    }

    /// Asks for `item`'s evaluation as [`Self::request_issue_evaluation`] does; one that
    /// `evicts` nothing is refused while the urgent queue is full.
    pub(super) fn ask_issue_evaluation(
        &self,
        item: &crate::hub::HubItem,
        forced_agent: Option<crate::agents::AgentChoice>,
        evicts: bool,
    ) -> bool {
        if self.is_closing() {
            return false;
        }

        let force = forced_agent.is_some();
        let agent = if let Some(agent) = forced_agent {
            agent
        } else {
            if item.kind != crate::lane::WorkKind::Issue {
                return false;
            }

            let settings = self.current_settings();
            let Some(agent) = self.issue_eval_agent(&settings) else {
                return false;
            };
            if !settings.lanes().auto_triage || self.issue_eval_over_quota(&settings, &agent.name) {
                return false;
            }

            let interval_secs = u64::from(settings.lanes().issue_eval_interval_hours) * 3600;
            if !crate::hub::eval::is_evaluation_stale(item, interval_secs, crate::usage::now_secs())
            {
                return false;
            }

            agent
        };
        let ctx = crate::hub::eval::EvalContext {
            agent,
            hub: self.hub.clone(),
            agents: self.agents.clone(),
            notify: Arc::clone(&self.signals.hub),
        };

        if evicts {
            self.issue_eval.enqueue_urgent(item.clone(), ctx, force)
        } else {
            self.issue_eval.enqueue_urgent_if_room(item.clone(), ctx)
        }
    }

    /// Panics when a test asked the open project's runner for it at `at`.
    #[cfg(test)]
    pub(crate) fn panic_if(&self, at: &'static str) {
        if let Ok(runner) = self.runner() {
            runner.panic_if(at);
        }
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

    /// The runner a page's request addressed to the repository at `path` goes to (issues #301,
    /// #302): the open project's when `path` is it, else the background pool's, which `make`
    /// makes when none is live, as Autopilot's starts do ([`Site::runner_for_repo`]). Starting
    /// work there never switches the open project; an answer reaches whichever runner holds
    /// the run. A run id is a runner's own, so the repository and the id together address a
    /// run, and the same id in two repositories never meets.
    ///
    /// Only the open project and the repositories the Hub follows are reached: a page cannot
    /// make or drive a runner in any folder it names.
    ///
    /// # Errors
    ///
    /// [`Error::NotWatched`] for another repository, [`Error::NoSuchRequest`] when `make` is
    /// false and no runner of the window's is live there (so no run of it waits), and as
    /// [`Repo::open`] and [`Site::runner_for_repo`].
    pub(crate) fn watched_runner(&self, path: &str, make: bool) -> Result<Arc<Runner>> {
        let repo = self.watched_repo(path)?;
        if make {
            self.runner_for_repo(repo.root())
        } else {
            self.live_runner_at(repo.root()).ok_or(Error::NoSuchRequest)
        }
    }

    /// The repository at `path` when it is the open project or one the Hub follows, by its
    /// root: what [`Site::watched_runner`] may reach.
    ///
    /// # Errors
    ///
    /// [`Error::NotWatched`] for any other folder, and as [`Repo::open`].
    pub(crate) fn watched_repo(&self, path: &str) -> Result<Repo> {
        let given = Path::new(path);
        let open_root = self.repo().ok().map(|repo| repo.root().to_path_buf());
        let same = |a: &Path, b: &Path| {
            a == b
                || a.canonicalize()
                    .is_ok_and(|a| b.canonicalize().is_ok_and(|b| a == b))
        };
        let is_open = |root: &Path| open_root.as_deref().is_some_and(|open| same(open, root));
        if !is_open(given) && !self.hub.is_monitored(path) {
            return Err(Error::NotWatched {
                path: given.to_path_buf(),
            });
        }

        let repo = Repo::open(given)?;
        // The root too, not only the folder given: a subdirectory is refused unless its
        // repository's root is followed.
        let root = repo.root();
        if !is_open(root) && !self.hub.is_monitored(&root.to_string_lossy()) {
            return Err(Error::NotWatched {
                path: given.to_path_buf(),
            });
        }

        Ok(repo)
    }

    /// The reply to `request` that no route gives: a page file's, or the refusal of another
    /// repository by [`Site::refuse_elsewhere`]; `None` for a route to answer.
    fn answer_before_routes(&self, request: &Request<Vec<u8>>) -> Option<Reply> {
        let (uri, method) = (request.uri(), request.method());
        if let Some(asset) = page_asset(uri.path()) {
            return Some(if *method == Method::GET {
                asset
            } else {
                not_allowed("GET")
            });
        }

        let refused = self.refuse_elsewhere(uri.path(), method, uri.query().unwrap_or(""));

        refused.err().map(|error| json_or_error(Err(error)))
    }

    /// Refuses a request that changes something, or reads one of [`OPEN_PROJECT_READS`], and
    /// names in `?repo=` a repository other than
    /// the open project, at a route that acts only on the open project: it would otherwise act
    /// there, on whatever the open project holds by the same id (issue #345). The routes in
    /// [`REPO_ROUTES`] read `?repo=` themselves, and so does every other `GET` that takes it.
    ///
    /// # Errors
    ///
    /// [`Error::NotWatched`] as [`Site::watched_repo`] gives it, and [`Error::BadRequest`] for
    /// a followed repository that is not the open one.
    fn refuse_elsewhere(&self, path: &str, method: &Method, query: &str) -> Result<()> {
        let reads = *method == Method::GET && !OPEN_PROJECT_READS.contains(&path);
        if reads || REPO_ROUTES.contains(&path) || !path.starts_with("/api/") {
            return Ok(());
        }

        let Some(named) = query_param(query, "repo")? else {
            return Ok(());
        };
        let repo = self.watched_repo(&named)?;
        let open = self.repo()?;
        let same = repo.root() == open.root()
            || repo.root().canonicalize().ok() == open.root().canonicalize().ok();
        if same {
            return Ok(());
        }

        Err(Error::BadRequest(format!(
            "{path} acts only on the open project, not on {}",
            repo.root().display()
        )))
    }

    /// The runner of the repository a request's `?repo=` names ([`Site::watched_runner`]), or
    /// the open project's when it names none, as before there were background runners.
    pub(crate) fn runner_in(&self, query: &str, make: bool) -> Result<Arc<Runner>> {
        match query_param(query, "repo")? {
            Some(path) => self.watched_runner(&path, make),
            None => self.open_project(|project| Arc::clone(&project.runner)),
        }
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

    /// How many pipelines have an agent at work, over every repository open or kept in the
    /// background, and the repositories they run in: what Autopilot's limits count. A
    /// pipeline that waits at its Plan Gate is in neither: it may wait there for days, and
    /// would hold its repository and a slot the whole time with nothing running.
    fn running_pipeline_counts(&self) -> (usize, std::collections::HashSet<PathBuf>) {
        let mut total = 0usize;
        let mut running_repos = std::collections::HashSet::new();
        for (root, runner) in self.live_runners() {
            let count = runner.running_pipeline_count();
            if count > 0 {
                total += count;
                running_repos.insert(root);
            }
        }

        (total, running_repos)
    }

    /// The repositories, open or kept in the background, with a pipeline that waits at its
    /// Plan Gate.
    fn repos_with_a_gate_waiting(&self) -> std::collections::HashSet<PathBuf> {
        self.live_runners()
            .into_iter()
            .filter(|(_, runner)| runner.has_pipeline_at_gate())
            .map(|(root, _)| root)
            .collect()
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
        self.restore_projects();
        let _recent = lock(&self.recent_lock);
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

        let hub_for_change = self.hub.clone();
        runner.set_pr_changed_callback(Arc::new(move |repo_root, url, change| {
            let root = repo_root.to_string_lossy();
            match change {
                PrChange::Ready => hub_for_change.mark_ready(&root, url),
                PrChange::Pushed(commit) => hub_for_change.follow_pr(&root, url, Some(commit)),
            }
        }));

        let (history, hub_changed) = (self.autopilot.clone(), Arc::clone(&self.signals.hub));
        runner.set_autopilot_ended_callback(Arc::new(move |repo_root, pipeline| {
            if let Some((outcome, detail)) = autopilot::step_outcome(pipeline)
                && history.record_step(repo_root, &pipeline.id, outcome, detail)
            {
                (hub_changed)();
            }
        }));

        // Read from the file at each step, which is rare: Autopilot turned off since its launch
        // takes no step. Paused, it is still on: a pause holds launches back, not the step of
        // a pipeline already launched.
        let settings_file = self.settings_file.clone();
        runner.set_autopilot_on_check(Arc::new(move || {
            settings_file
                .as_deref()
                .is_some_and(|file| settings::load(file).settings.autopilot().enabled)
        }));

        // Read at each step too, and from the settings alone: a command the repository's own
        // files gave would be one the checked work may have written.
        let settings_file = self.settings_file.clone();
        let root = runner.repo().root().to_path_buf();
        runner.set_check_command(Arc::new(move || {
            let settings = settings::load(settings_file.as_deref()?).settings;

            settings.autopilot().check_command(&root).map(str::to_owned)
        }));

        let hub_for_open = self.hub.clone();
        if let Some(weak_site) = self.self_weak.get().cloned() {
            let weak_space = std::sync::Weak::clone(&weak_site);
            let weak_open = std::sync::Weak::clone(&weak_site);
            let weak_request = std::sync::Weak::clone(&weak_site);
            let weak_quota = std::sync::Weak::clone(&weak_site);
            runner.set_quota_check(Arc::new(move |agent| {
                weak_quota.upgrade()?.stage_over_quota(agent, QUOTA_WAIT)
            }));
            runner.set_request_callback(Arc::new(move |repo_root, request| {
                if let Some(site) = weak_request.upgrade() {
                    site.on_run_request(repo_root, request);
                }
            }));
            runner.set_space_reclaimer(Arc::new(move |requesting_root, stop| {
                if let Some(site) = weak_space.upgrade() {
                    site.reclaim_space_from_other_repos(requesting_root, stop);
                }
            }));
            runner.set_pr_merged_callback(Arc::new(move |repo_root, pr_num, issues, skip_id| {
                if let Some(site) = weak_site.upgrade() {
                    site.on_pr_merged(repo_root, pr_num, issues, skip_id);
                }
            }));
            runner.set_pr_opened_callback(Arc::new(move |repo_root, opened| {
                if let Some(site) = weak_open.upgrade() {
                    site.on_pr_opened(repo_root, &opened);
                }
            }));
        } else {
            // Even before `start_background_services` runs (or in tests without background
            // daemons), immediately add newly opened PRs to the Hub PR list.
            runner.set_pr_opened_callback(Arc::new(move |repo_root, opened| {
                let _ = hub_for_open.record_opened_pr(repo_root, &opened);
            }));
        }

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

    /// Attaches the Site-level cross-repo worktree eviction callback to any runners created
    /// before `self_weak` was initialized.
    fn attach_space_reclaimer_to_existing(self: &Arc<Self>) {
        let make_cb = || {
            let weak_site = Arc::downgrade(self);
            Arc::new(move |requesting_root: &Path, stop: &dyn Fn() -> bool| {
                if let Some(site) = weak_site.upgrade() {
                    site.reclaim_space_from_other_repos(requesting_root, stop);
                }
            }) as crate::run::SpaceReclaimer
        };

        let make_merge_cb = || {
            let weak_site = Arc::downgrade(self);
            Arc::new(
                move |repo_root: &Path,
                      pr_num: Option<u64>,
                      issues: &[u64],
                      skip_id: Option<&str>| {
                    if let Some(site) = weak_site.upgrade() {
                        site.on_pr_merged(repo_root, pr_num, issues, skip_id);
                    }
                },
            ) as crate::run::PrMergedCallback
        };

        let make_open_cb = || {
            let weak_site = Arc::downgrade(self);
            Arc::new(
                move |repo_root: &Path, opened: crate::run::OpenedPullRequest| {
                    if let Some(site) = weak_site.upgrade() {
                        site.on_pr_opened(repo_root, &opened);
                    }
                },
            ) as crate::run::PrOpenedCallback
        };

        let make_request_cb = || {
            let weak_site = Arc::downgrade(self);
            Arc::new(move |repo_root: &Path, request: &crate::run::RunRequest| {
                if let Some(site) = weak_site.upgrade() {
                    site.on_run_request(repo_root, request);
                }
            }) as crate::run::RunRequestCallback
        };

        let make_quota_check = || {
            let weak_site = Arc::downgrade(self);
            Arc::new(move |agent: &str| weak_site.upgrade()?.stage_over_quota(agent, QUOTA_WAIT))
                as crate::run::QuotaCheck
        };
        if let Some(project) = self
            .project
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            project.runner.set_space_reclaimer(make_cb());
            project.runner.set_pr_merged_callback(make_merge_cb());
            project.runner.set_pr_opened_callback(make_open_cb());
            project.runner.set_request_callback(make_request_cb());
            project.runner.set_quota_check(make_quota_check());
        }

        for project in lock(&self.background_projects).values() {
            project.runner.set_space_reclaimer(make_cb());
            project.runner.set_pr_merged_callback(make_merge_cb());
            project.runner.set_pr_opened_callback(make_open_cb());
            project.runner.set_request_callback(make_request_cb());
            project.runner.set_quota_check(make_quota_check());
        }
    }

    /// Tells the engineer that a run in the repository at `repo_root` asks them something
    /// nobody answered for them, or that its pipeline's stage was stopped as nobody did
    /// (`Runner::request_opened`): an unread entry of the Activity feed for a pipeline's item
    /// the Hub shows, and a desktop notification at once, which a request counts as urgent
    /// for (any notification setting but Off). A run of no such item is told by the
    /// notification alone. A request closed waits for the engineer no more: its entry is
    /// marked read, and kept.
    fn on_run_request(&self, repo_root: &Path, request: &crate::run::RunRequest) {
        let root = repo_root.to_string_lossy();
        // Even as the project or app closes, which stops its runs: the entry is read then.
        let Some((kind, summary)) = crate::autopilot::request_summary(request) else {
            let known = self
                .hub
                .close_request(&root, &request.run_id, request.request.number);
            if !known
                && request.is_pipeline_s()
                && let Some(item) = request.item
            {
                self.hub.close_pipeline_waits(&root, item);
            }

            return;
        };

        if self.is_closing() {
            return;
        }

        let level = self.current_settings().autopilot().notifications;
        let raised = self
            .hub
            .raise_for_engineer(&root, request, kind, summary.clone());
        if let Some(event) = raised {
            crate::autopilot::notify_events(&[event], level);
        } else {
            let name = repo_root.file_name().map_or_else(
                || root.to_string(),
                |name| name.to_string_lossy().into_owned(),
            );
            crate::autopilot::notify_request(&name, &request.run_id, &summary, level);
        }
    }

    /// Asks sibling pooled projects (and the open project when different from `requesting_root`)
    /// to evict build folders / idle worktrees when the shared volume drops below `room::FLOOR`,
    /// until `stop` says to stop ([`Runner::make_room_on_disk`]).
    fn reclaim_space_from_other_repos(&self, requesting_root: &Path, stop: &dyn Fn() -> bool) {
        let mut runners: Vec<Arc<Runner>> = lock(&self.background_projects)
            .iter()
            .filter(|(root, _)| root.as_path() != requesting_root)
            .map(|(_, project)| Arc::clone(&project.runner))
            .collect();
        if let Ok(open) = self.open_project(|project| {
            (project.repo.root() != requesting_root).then(|| Arc::clone(&project.runner))
        }) && let Some(runner) = open
        {
            runners.push(runner);
        }
        for runner in runners {
            if stop() || runner.evict_idle_for_space(stop) {
                break;
            }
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
        if let Some(reply) = self.answer_before_routes(request) {
            return reply;
        }

        let uri = request.uri();
        let method = request.method();
        let query = uri.query().unwrap_or("");
        let body = request.body();

        match uri.path() {
            "/api/repo" => on(method, &Method::GET, "GET", || self.repo_info()),
            "/api/recent" => self.respond_recent(method, query),
            "/api/welcome/quote" => on(method, &Method::GET, "GET", || Ok(self.welcome_quote())),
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
            "/api/image" => self.respond_image(method, query),
            "/api/file/commits" => on(method, &Method::GET, "GET ?path=<path>", || {
                self.file_commits(query)
            }),
            "/api/file/commit" => self.respond_file_commit(method, query),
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
            path @ ("/api/usage"
            | "/api/usage/refresh"
            | "/api/search"
            | "/api/working-diff"
            | "/api/open-editor"
            | "/api/highlight"
            | "/api/highlight/batch") => self.respond_workspace(path, method, query, body),
            "/api/layout" => match *method {
                Method::GET => reply(StatusCode::OK, "application/json", self.layout()),
                Method::PUT => json_or_error(self.save_layout(body)),
                _ => not_allowed("GET the pane widths or PUT new ones"),
            },
            path if path.starts_with("/api/analysis") => self.respond_analysis(request),
            "/api/runs" => on(method, &Method::GET, "GET", || self.runs(query)),
            path if path == "/api/run" || path.starts_with("/api/run/") => {
                self.respond_run(path, method, query, body)
            }
            path if path == "/api/thread" || path.starts_with("/api/thread/") => {
                self.respond_thread(path, method, query, body)
            }
            path if path == "/api/plans" || path.starts_with("/api/plans/") => {
                self.respond_plans(path, method, query, body)
            }
            path if path.starts_with("/api/update") => self.respond_update(path, method, query),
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
        let files = crate::repo::with_staged_deletions(files, &file_status);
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
            "/api/working-diff" => on(method, &Method::GET, "GET", || self.working_diff(query)),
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
            "/api/highlight/batch" => on(
                method,
                &Method::POST,
                "POST {\"blocks\": [{\"language\": \"rust\", \"text\": \"...\"}]}",
                || self.highlight_batch(body),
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

    /// The commits that touched the file the query names ([`Repo::file_commits`]).
    fn file_commits(&self, query: &str) -> Result<Vec<u8>> {
        let path = required(query, "path")?;
        let commits = self.repo()?.file_commits(&path)?;
        Ok(to_json(&serde_json::json!({ "commits": commits })))
    }

    /// What one of them changed in it ([`Repo::file_commit_diff`]).
    fn file_commit(&self, query: &str) -> Result<Vec<u8>> {
        let path = required(query, "path")?;
        let id = required(query, "id")?;
        Ok(to_json(&self.repo()?.file_commit_diff(&path, &id)?))
    }

    /// The uncommitted changes, of one file when the query names it.
    fn working_diff(&self, query: &str) -> Result<Vec<u8>> {
        let path = query_param(query, "path")?;
        Ok(to_json(&self.repo()?.working_diff(path.as_deref())?))
    }

    /// Colors a fenced code block as the code pane colors a file of its language. It reads
    /// no file, so it needs no open project; a language with no grammar gives plain lines.
    fn highlight(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: HighlightBody = parse_body(body, Error::BadRequest)?;
        self.highlight_cached(request.language, request.text)
    }

    fn highlight_cached(&self, language: String, text: String) -> Result<Vec<u8>> {
        if let Some(cached) = lock(&self.highlight_cache).get(&language, &text) {
            return Ok(cached.to_vec());
        }

        let lines = self.highlighter.block(&language, &text)?;
        let json = to_json(&HighlightView { lines });
        lock(&self.highlight_cache).insert(language, text, Arc::from(json.as_slice()));

        Ok(json)
    }

    /// Colors up to [`MAX_HIGHLIGHT_BATCH`] fenced code blocks in one round trip, reusing the
    /// per-block [`HighlightCache`] entries without re-serializing cached JSON. Enforces combined
    /// input byte and wall-clock budgets so one large batch cannot starve page workers.
    fn highlight_batch(&self, body: &[u8]) -> Result<Vec<u8>> {
        const MAX_HIGHLIGHT_BATCH_BYTES: usize = 2 * 1024 * 1024;
        const HIGHLIGHT_BATCH_BUDGET: std::time::Duration = std::time::Duration::from_secs(3);

        let request: HighlightBatchBody = parse_body(body, Error::BadRequest)?;
        if request.blocks.len() > MAX_HIGHLIGHT_BATCH {
            return Err(Error::BadRequest(format!(
                "highlight batch has {} blocks (at most {MAX_HIGHLIGHT_BATCH})",
                request.blocks.len()
            )));
        }

        let total_bytes: usize = request.blocks.iter().map(|b| b.text.len()).sum();
        if total_bytes > MAX_HIGHLIGHT_BATCH_BYTES {
            return Err(Error::BadRequest(format!(
                "highlight batch is {total_bytes} bytes (at most {MAX_HIGHLIGHT_BATCH_BYTES})"
            )));
        }

        let started = std::time::Instant::now();
        let mut out = Vec::with_capacity(request.blocks.len() * 256 + 16);
        out.extend_from_slice(br#"{"results":["#);
        for (index, block) in request.blocks.into_iter().enumerate() {
            if index > 0 {
                out.push(b',');
            }

            let item = if started.elapsed() >= HIGHLIGHT_BATCH_BUDGET {
                // Report null lines so the client does not cache uncolored fallback output.
                br#"{"lines":null}"#.to_vec()
            } else {
                self.highlight_cached(block.language, block.text)?
            };
            out.extend_from_slice(&item);
        }

        out.extend_from_slice(b"]}");

        Ok(out)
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

    fn respond_recent(&self, method: &Method, query: &str) -> Reply {
        match *method {
            Method::GET => reply(StatusCode::OK, "application/json", self.recent()),
            Method::DELETE => match query_value(query, "path").filter(|path| !path.is_empty()) {
                Some(path) => json_or_error(self.remove_recent(&path)),
                None => bad_request("expected ?path=<percent-encoded path>"),
            },
            _ => not_allowed("GET the recent projects or DELETE ?path=<path>"),
        }
    }

    fn recent(&self) -> Vec<u8> {
        let _recent = lock(&self.recent_lock);
        self.recent_unlocked()
    }

    fn recent_unlocked(&self) -> Vec<u8> {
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

    fn remove_recent(&self, path: &str) -> Result<Vec<u8>> {
        let recent = lock(&self.recent_lock);
        if self.bench.is_none()
            && let Some(file) = self.recent_file.as_deref()
        {
            recent::remove(file, path)?;
        }

        let reply = self.recent_unlocked();
        drop(recent);
        if self.bench.is_none() {
            self.hub.remove_repo(path);
            self.issue_eval.clear_repo(path);

            // Another working tree of the same clone may be a project, which the Hub left out
            // while it listed this one: it is followed now, not only at the next start.
            if let Some(file) = self.recent_file.as_deref() {
                self.follow_projects(&recent::list(file));
            }
        }

        Ok(reply)
    }

    /// The reply to `GET /api/welcome/quote`: the user's first name for the Welcome greeting.
    /// Quotes come strictly from the bundled offline collection (`ui/welcome-quotes.js`); Postil
    /// never phones home to a third-party quote API.
    fn welcome_quote(&self) -> Vec<u8> {
        let user_name = self.user_name.get_or_init(resolve_user_first_name).clone();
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
        self.watch_open_project();

        Ok(b"{}".to_vec())
    }

    /// Adds the repository at `root`, about to be followed from the Hub, to the projects: the
    /// Hub follows projects only. A benchmark changes no list.
    fn add_project(&self, root: &Path) -> Result<()> {
        self.restore_projects();
        let _recent = lock(&self.recent_lock);
        match self.recent_file.as_deref() {
            Some(file) if self.bench.is_none() => recent::add(file, root),
            _ => Ok(()),
        }
    }

    /// Makes the Hub follow the projects and nothing else, at start: a repository it lists that
    /// is no project is taken off it, and a project it does not list is added when it syncs with
    /// GitHub ([`HubManager::watch_opened`]). Every change made to one list since is made to
    /// the other, so this finds a difference only in lists an older Postil wrote, or in one
    /// edited or lost. A list of projects that cannot be read or saved changes nothing.
    ///
    /// A repository of the Hub becomes a project instead of being taken off when the list may
    /// miss it for no choice of the engineer's: an older Postil may have cut the list
    /// ([`recent::OLD_LIMIT`]), or a worktree of it is a project.
    fn link_projects(&self) {
        let Some((projects, followed)) = self.restore_projects() else {
            return;
        };

        let kept: HashSet<String> = projects.iter().map(|path| canonical_or_raw(path)).collect();
        let strays: Vec<&String> = followed
            .iter()
            .filter(|path| !kept.contains(&canonical_or_raw(path)))
            .collect();
        let maybe_cut = projects.len() == recent::OLD_LIMIT;
        // Read only when there is a stray to compare: opening a repository runs git.
        let clones: HashSet<PathBuf> = if strays.is_empty() {
            HashSet::new()
        } else {
            projects.iter().filter_map(|path| clone_of(path)).collect()
        };

        for path in strays {
            let is_project = maybe_cut || clone_of(path).is_some_and(|dir| clones.contains(&dir));
            if is_project && self.add_project(Path::new(path)).is_ok() {
                continue;
            }

            self.hub.remove_repo(path);
            self.issue_eval.clear_repo(path);
        }

        self.follow_projects(&projects);
    }

    /// The projects, and the repositories the Hub lists. Projects that are missing or cannot be
    /// read are made again from the Hub's first ([`recent::list_or_restore`]), so every write of
    /// the list calls this before: it would replace a damaged one by its own entry alone.
    /// `None` in a benchmark, with no configuration directory, and for a list this build cannot
    /// read or save.
    fn restore_projects(&self) -> Option<(Vec<String>, Vec<String>)> {
        let file = self
            .recent_file
            .as_deref()
            .filter(|_| self.bench.is_none())?;
        let followed = self.hub.listed_paths();
        let _recent = lock(&self.recent_lock);
        let projects = recent::list_or_restore(file, &followed).ok()??;

        Some((projects, followed))
    }

    /// Lists on the Hub each of `projects` it does not list, as opening it would.
    fn follow_projects(&self, projects: &[String]) {
        for path in projects {
            if self.hub.is_monitored(path) {
                continue;
            }

            // A folder no longer a repository opens as the one around it, which is no project.
            if let Ok(repo) = Repo::open(Path::new(path))
                && repo.root() == Path::new(path)
            {
                self.hub.watch_opened(&Arc::new(repo));
            }
        }
    }

    /// Lists the project the engineer just opened on the Hub, selected, when it is not listed
    /// and syncs with GitHub ([`HubManager::watch_opened`]), so the page, reloading into it,
    /// shows its issues and pull requests. Opening is the engineer's act, so one they removed
    /// from the Hub is listed again; a benchmark changes no list.
    fn watch_open_project(&self) {
        if self.bench.is_some() {
            return;
        }
        if let Ok(repo) = self.repo() {
            self.hub.watch_opened(&repo);
        }
    }

    /// The reply to `/api/file/commit`, as [`Site::respond`] gives it.
    fn respond_file_commit(&self, method: &Method, query: &str) -> Reply {
        on(method, &Method::GET, "GET ?path=<path>&id=<commit>", || {
            self.file_commit(query)
        })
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
        if let Some(commit) = http::query_param(query, "at")? {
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
        let agent = settings.for_job(settings.analyzer()?, EffortJob::Map);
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
                    Ok(agent) => {
                        let threshold = f64::from(
                            settings
                                .autopilot()
                                .quota_pause_threshold_percent
                                .clamp(10, 100),
                        );
                        if let crate::usage::quota::QuotaGate::OverLimit {
                            agent: limited,
                            used_percent,
                        } = self.quotas.check_gate(&[agent.name.as_str()], threshold)
                        {
                            CheckView::Blocked {
                                reason: format!(
                                    "{limited} quota at {used_percent:.0}% (limit {threshold:.0}%)"
                                ),
                            }
                        } else {
                            match runner.analyze_checked(
                                settings.for_job(agent, EffortJob::Map),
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
                            }
                        }
                    }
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
    /// other notes. Work nobody applied, in a thread the note was the last of, goes with it only
    /// when `with_work` (`&work=1`): when the page said so as it asked. What it knows of the
    /// thread may be older than what is deleted here.
    fn delete_note(&self, id: &str, with_work: bool) -> Result<Vec<u8>> {
        let (repo, runner) = self.repo_and_runner()?;
        let (review, sent_in) = notes::delete(&repo, id)?;

        // A run goes with its last note (docs/design.md, "Runs"). The note is deleted by now:
        // a log that cannot be removed is reported, and tried again at the next delete.
        runner.delete_runs_without_notes(sent_in.as_deref().filter(|_| with_work))?;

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
    /// DELETE `?id=N1`, with `&work=1` its thread's unapplied work too.
    fn respond_notes(&self, method: &Method, query: &str, body: &[u8]) -> Reply {
        let id = query_value(query, "id");
        match (method, id) {
            (&Method::GET, _) => json_or_error(self.notes()),
            (&Method::POST, _) => json_or_error(self.add_note(body)),
            (&Method::DELETE, Some(id)) => {
                let with_work = query_value(query, "work").as_deref() == Some("1");
                json_or_error(self.delete_note(&id, with_work))
            }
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

        let node = http::query_param(query, "node")?.filter(|label| !label.is_empty());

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

        // Re-check the FileStamp after reading so a concurrent save or creation between metadata
        // and load never poisons `settings_cache` with a mismatched stamp.
        let post_stamp = match std::fs::metadata(file) {
            Ok(meta) => FileStamp::of(&meta).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(None),
            Err(_) => None,
        };
        // A file that could not be used is read again each time: a fix to its mode or owner
        // changes neither its time nor its length, and a cached problem would outlast it.
        if loaded.problem.is_none() && post_stamp == Some(stamp) {
            *lock(&self.settings_cache) = Some(SettingsCache {
                stamp,
                loaded: loaded.clone(),
            });
        } else if loaded.problem.is_some() {
            *lock(&self.settings_cache) = None;
        }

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
        let agent_memory_auto = loaded.settings.team_memory() == TeamMemory::Auto;
        let resolved_settings = loaded.settings.with_resolved_memory(memory_ready);

        to_json(&SettingsView {
            settings: &resolved_settings,
            agent_memory_auto,
            problem: loaded.problem,
            revision: loaded.revision,
            file,
            first_run: loaded.first_run,
            repositories: self
                .hub
                .watched_repos()
                .into_iter()
                .map(|(path, _)| path)
                .collect(),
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
        let before = self.current_settings();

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

        // What it turned on considers every watched item as it stands, at the scheduler's tick
        // this wakes.
        self.end_pause_at_switch(before.autopilot(), settings.autopilot());
        self.start_autopilot_catch_up(before.autopilot(), settings.autopilot());
        self.hub.wake_scheduler();

        Ok(self.settings())
    }

    /// The reply to `POST /api/settings/reset`: writes the defaults over the file, if it is
    /// still at the revision the body names.
    fn reset_settings(&self, body: &[u8]) -> Result<Vec<u8>> {
        let _saving = lock(&self.settings_lock);
        let request: ResetSettings = parse_body(body, Error::InvalidSettings)?;
        let file = self.settings_file.as_deref().ok_or(Error::NoHome)?;
        let before = self.current_settings();
        let reset = settings::reset(file, &request.revision);
        self.invalidate_settings_cache();
        reset?;
        self.end_pause_at_switch(before.autopilot(), self.current_settings().autopilot());

        // The defaults may change Autopilot's schedule, as a save may.
        self.hub.wake_scheduler();

        Ok(self.settings())
    }

    /// The reply to `POST /api/agents/models`: what each agent in the body reports it offers,
    /// probing the ones not asked yet in the background (`models.rs`), and the effort levels of
    /// the models the body names. Never waits for a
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
        let in_use = |name: &str| {
            let models = request.effort_of.get(name);
            models.map_or(&[][..], Vec::as_slice)
        };
        for name in request.agents.iter().cloned() {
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

        let asked: Vec<(&str, &[String])> = probed
            .iter()
            .map(|(name, command)| (command.as_str(), in_use(name)))
            .collect();
        let reports = self.models.query(&asked);
        models.extend(probed.iter().map(|(name, _)| name.clone()).zip(reports));
        let loading = models
            .iter()
            .any(|(name, report)| report.lacks(in_use(name)));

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

        let requested_scope = match http::query_param(query, "scope")? {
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

        let range = match http::query_param(query, "range")? {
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
            Some((offset, prev)) => match ledger::read_tail(file, offset, (dev, ino)) {
                Ok(chunk) => chunk.map(|c| (prev, c)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    *lock(&self.ledger_cache) = None;

                    return Ok(Arc::from([]));
                }
                Err(error) => return Err(error),
            },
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

        // First, and before anything slow: an install's swap is waited for, and none begins
        // after, so the app never exits with its bundle half replaced.
        self.updater.close();
        self.hub.stop_scheduler();

        // Taken first, so the write lock is not held while the runner stops its agents.
        let open = self
            .project
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take();

        let mut projects: Vec<Project> = Vec::new();
        if let Some(project) = open {
            projects.push(project);
        }

        projects.extend(lock(&self.background_projects).drain().map(|(_, p)| p));

        // Close projects, model probes, and the memory server in parallel so slow git snapshots
        // on one project never exhaust `QUIT_WAIT` before other processes are reaped.
        std::thread::scope(|scope| {
            scope.spawn(|| self.issue_eval.close());
            scope.spawn(|| self.models.close());
            scope.spawn(|| self.memory.close());
            for project in projects {
                scope.spawn(move || project.close());
            }
        });

        self.plans.clear_all_active_runs();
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

#[cfg(test)]
pub(crate) mod tests;
