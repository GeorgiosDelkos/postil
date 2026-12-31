//! The API the page calls: [`Site`], which answers each request on the `postil://` scheme
//! with the page's own files or JSON, and the request and reply types of its routes.
//!
//! The rest is in files of their own under `site/`: `http.rs` holds the page's files, the
//! replies and the reading of a request, which know no route; `projects.rs` the open project
//! and those in the background; `autopilot.rs` what Autopilot launches; `evaluation.rs` the
//! Hub's evaluations; and each `*_routes.rs` one family of routes.
//!
//! `shell.rs` owns the window and hands every request to one of the page workers that share
//! the `Site` (`spawn_site_worker`); this module never touches the window.

mod analysis_routes;
mod autopilot;
mod cache;
mod evaluation;
mod http;
mod hub_routes;
mod image_routes;
mod issue_routes;
mod memory_routes;
mod plan_routes;
mod pr_routes;
mod projects;
mod run_routes;
mod settings_routes;
mod update_routes;
mod usage_routes;
mod views;

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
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
    bad_request, given, json_or_error, not_allowed, not_found, on, parse_body, query_param,
    query_value, required, to_json,
};
use self::views::{
    EditNote, FileView, HighlightBatchBody, HighlightBody, HighlightView, LiveRun, LocalOnly,
    MAX_HIGHLIGHT_BATCH, OpenEditorBody, RepoInfo,
};
use crate::adapters;
use crate::agents::{self, Scanner};
use crate::autopilot::AutopilotManager;
use crate::definitions::Definitions;
use crate::error::{Error, Result};
use crate::files::config_dir;
use crate::folders::{self, SaveFolders};
use crate::highlight::{self, Highlighter};
use crate::hub::{HubEvent, HubEventKind, HubItem, HubManager, SyncPace};
use crate::memory::Memory;
use crate::models::ModelProber;
use crate::notes::{self, NewNote, Review};
use crate::plans::PlanManager;
use crate::recent;
use crate::repo::{FileStamp, Repo};
use crate::run::{Runner, Signals};
#[cfg(test)]
use crate::settings::RawSettings;
use crate::settings::{self, Settings};
use crate::sync::{lock, read, write};
use crate::update::Updater;
use crate::usage::{
    quota::{QuotaFetch, QuotaPoller},
    scanner::SessionScanner,
};

/// The settings' file name in the configuration directory.
const SETTINGS_FILE: &str = "settings.json";

/// How often the registry is asked for a newer adapter. Arbitrary: releases are days apart,
/// asking is one request, and a model list is asked for again as often (`models.rs`).
const ADAPTER_CHECK: Duration = Duration::from_hours(1);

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

/// The routes that change something and read `?repo=<path>` to act in that repository's
/// runner, open or in the background ([`Site::watched_repo`]). Every other route that changes
/// something acts only on the open project, and [`Site::refuse_elsewhere`] refuses it another.
const REPO_ROUTES: &[&str] = &[
    "/api/first-commit",
    "/api/pr/merge",
    "/api/pr/review",
    "/api/pr/reply",
    "/api/pr/resolve",
    "/api/lane/start",
    "/api/lane/resolve-conflicts",
    "/api/lane/gate/approve",
    "/api/lane/gate/revise",
    "/api/lane/plan/edit",
    "/api/lane/plan/skip-judge",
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
        if let Some(first) = full.split_whitespace().next() {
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
    background_projects: Mutex<HashMap<PathBuf, Project>>,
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
    /// Where the engineer's unsent words are kept (`kept.rs`); `None`, for the same reason as
    /// `recent_file`, keeps them in each window only, until it closes.
    kept_file: Option<PathBuf>,
    /// Where completed runs' usage records are appended (`usage/ledger.rs`).
    usage_file: Option<PathBuf>,
    /// Cached parsed records of `usage_file`, keyed by `(modified, len)` so repeated usage
    /// polls do not re-read and re-parse `usage.jsonl`.
    ledger_cache: Mutex<Option<LedgerCache>>,
    /// Cached user first name for the personal Welcome greeting.
    user_name: OnceLock<Option<String>>,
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
    issue_drafts: Arc<Mutex<HashMap<String, issue_routes::IssueDraft>>>,
    /// Numbers the issue drafts.
    issue_draft_seq: AtomicU64,
    /// The app's own updates from GitHub's releases (`update.rs`).
    updater: Updater,
    /// Set by [`Site::shutdown`]: the background services then start nothing more.
    closing: AtomicBool,
    /// Weak self-handle set by [`Site::start_background_services`] so runners can ask the Site
    /// to reclaim disk space from sibling pooled repositories on the same volume.
    self_weak: OnceLock<Weak<Self>>,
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
    definitions: OnceLock<Definitions>,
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
    /// background pool: megabytes of highlighted files ([`FileCache`]) that only a window asks
    /// for, and that are read again should the project be opened again.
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
            background_projects: Mutex::new(HashMap::new()),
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
            kept_file: config.map(|dir| dir.join("kept.json")),
            usage_file: config.map(|dir| dir.join("usage.jsonl")),
            ledger_cache: Mutex::new(None),
            user_name: OnceLock::new(),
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
            issue_drafts: Arc::new(Mutex::new(HashMap::new())),
            issue_draft_seq: AtomicU64::new(0),
            closing: AtomicBool::new(false),
            agents,
            quotas: QuotaPoller::live(config.map(|dir| dir.join("quota.json"))),
            sessions: SessionScanner::disabled(),
            self_weak: OnceLock::new(),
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

        // The project opened at start was made before this ran.
        self.wire_existing_runners();
        if self.bench.is_some() {
            return;
        }

        self.start_loading_models();
        self.start_keeping_adapters();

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
                    SyncPace {
                        interval_secs: 600,
                        autopilot: false,
                    },
                    |site| SyncPace::of(site.current_settings().autopilot()),
                )
            }),
            Arc::new(move || {
                weak_mem
                    .upgrade()
                    .is_some_and(|site| site.triages_with_memory())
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

    /// Asks the agents turned on for their models on a thread of its own, as the agent scan it
    /// waits for takes seconds. Holds no site meanwhile.
    fn start_loading_models(self: &Arc<Self>) {
        let agents = self.agents.clone();
        let weak = Arc::downgrade(self);
        let load = move || {
            agents.wait();
            if let Some(site) = weak.upgrade() {
                site.load_models();
            }
        };

        // With no thread to be had, a dialog asks for the lists as it opens.
        drop(
            std::thread::Builder::new()
                .name("model-lists".to_owned())
                .spawn(load),
        );
    }

    /// Keeps the adapters of the installed agents current ([`crate::adapters`]), on a thread of
    /// its own: at once, then every [`ADAPTER_CHECK`] while the window is open. After an update
    /// the agents are asked for their models again, since a new adapter may offer others. A
    /// check that fails is made again at the next: the agents start as they did.
    fn start_keeping_adapters(self: &Arc<Self>) {
        let Some(root) = adapters::root() else {
            return;
        };
        let agents = self.agents.clone();
        let weak = Arc::downgrade(self);
        let keep = move || {
            let mut seen = adapters::current_versions(&root);
            loop {
                let path = agents.wait();
                let installed = |adapter: &&adapters::Adapter| {
                    agents::built_in(adapter.agent)
                        .is_some_and(|agent| agents::find_program(agent.program, &path).is_some())
                };
                for adapter in adapters::ADAPTERS.iter().filter(installed) {
                    // Why one failed is left in its folder.
                    drop(adapters::keep_current(adapter, &root, &path));
                }

                // Another window's install counts too: it is the same folder.
                let now = adapters::current_versions(&root);
                let updated = now != seen;
                seen = now;

                // Holds no site while it waits, and ends with the window.
                match weak.upgrade() {
                    Some(site) if !site.is_closing() => {
                        if updated {
                            site.models.rescan();
                            site.load_models();
                        }
                    }
                    _ => return,
                }

                std::thread::sleep(ADAPTER_CHECK);
            }
        };

        // With no thread to be had, the agents start as their commands are written.
        drop(
            std::thread::Builder::new()
                .name("adapters".to_owned())
                .spawn(keep),
        );
    }

    fn handle_hub_events(&self, events: &[HubEvent], items: &[HubItem]) {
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
    ///
    /// The threads there whose open pull request the list lacks read how it ended
    /// ([`Runner::follow_unlisted_pulls`]), and those whose closed one it holds that it is open
    /// again ([`Runner::follow_reopened_pulls`]).
    pub(super) fn follow_pull_drafts(&self, repo_path: &str, items: &[HubItem], read_at: u64) {
        let pulls = items
            .iter()
            .filter(|item| item.kind == crate::lane::WorkKind::PullRequest);
        let listed: Vec<u64> = pulls.map(|item| item.number).collect();
        if let Some(runner) = self.live_runner_at(Path::new(repo_path)) {
            runner.follow_reopened_pulls(&listed);
            if listed.len() < crate::github::LIST_LIMIT {
                runner.follow_unlisted_pulls(&listed);
            }
        }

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
    fn retire_closed_work(&self, events: &[HubEvent]) {
        let mut by_repo: HashMap<&str, (Vec<u64>, Vec<u64>)> = HashMap::new();
        for ev in events {
            let is_pr = match ev.event_kind {
                HubEventKind::PrClosedOrMerged => true,
                HubEventKind::IssueClosed => false,
                _ => continue,
            };
            let (prs, issues) = by_repo.entry(ev.repo_path.as_str()).or_default();
            let closed = if is_pr { prs } else { issues };
            closed.push(ev.number);
        }

        let mut retired_plans = 0;
        for (repo_path, (prs, issues)) in by_repo {
            retired_plans += self.retire_plans(Path::new(repo_path), &issues);

            if let Some(runner) = self.live_runner_at(Path::new(repo_path)) {
                for pr_num in &prs {
                    runner.follow_closed_pull(*pr_num);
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
    /// (honoring `skip_id` when `cleanup == false` or local cleanup failed). Issues it did not
    /// close, as it went into another branch than the default one, stay as they are. One that had
    /// just been closed on GitHub is told of in the Activity bell.
    fn on_pr_merged(&self, repo_root: &Path, merged: &crate::run::MergedPull<'_>) {
        // While the Hub still holds it, which an event is made of.
        if let Some(number) = merged.number.filter(|_| merged.was_closed) {
            self.hub.raise_merged_closed(repo_root, number);
        }

        let all_closed_issues = self.hub.prune_merged_pr(
            repo_root,
            merged.number,
            merged.issues,
            merged.closes_issues,
        );
        // The page is told of the merge already: before the runs, whose worktrees take a while to
        // free, or it would offer to start the plan that was just built.
        if self.retire_plans(repo_root, &all_closed_issues) > 0 {
            (self.signals.hub)();
        }

        if let Some(runner) = self.live_runner_at(repo_root) {
            runner.retire_for_closed_pr_or_issues_except(
                merged.number,
                &all_closed_issues,
                merged.skip_id.as_slice(),
            );
        }
    }

    /// Retires the plans of the repository at `root` whose issues `closed` ends, and says how
    /// many.
    fn retire_plans(&self, root: &Path, closed: &[u64]) -> usize {
        if closed.is_empty() {
            return 0;
        }

        let still_open = self.hub.open_issue_numbers(root);

        self.plans
            .retire_for_closed_issues(&root.to_string_lossy(), closed, still_open.as_ref())
    }

    /// Called immediately after `Runner::open_pull_request` creates a draft pull request on
    /// GitHub: inserts the PR into the Hub cache right away (so Triage and the PR list update
    /// immediately) and triggers a background sync to hydrate full GitHub metadata and checks.
    fn on_pr_opened(&self, repo_root: &Path, opened: &crate::run::OpenedPullRequest) {
        if let Some(key) = self.hub.record_opened_pr(repo_root, opened) {
            self.hub.sync_repo(&key, self.triages_with_memory());
            self.hub.follow_pr(&key, &opened.number.to_string(), None);
        }
    }

    /// Panics when a test asked the open project's runner for it at `at`.
    #[cfg(test)]
    pub(crate) fn panic_if(&self, at: &'static str) {
        if let Ok(runner) = self.runner() {
            runner.panic_if(at);
        }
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
        if projects::same_folder(repo.root(), open.root()) {
            return Ok(());
        }

        Err(Error::BadRequest(format!(
            "{path} acts only on the open project, not on {}",
            repo.root().display()
        )))
    }

    /// Replaces the memory; it runs in the open project, when one is open, which is opened
    /// again so that its runner hands this memory to its runs.
    #[cfg(test)]
    pub(crate) fn with_memory(mut self, memory: Memory) -> Self {
        self.memory = memory;

        let open = write(&self.project).take();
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
        read(&self.project)
            .as_ref()
            .map(part)
            .ok_or(Error::NoProject)
    }

    /// The open project's repository.
    fn repo(&self) -> Result<Arc<Repo>> {
        self.open_project(|project| Arc::clone(&project.repo))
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
            "/api/first-commit" => on(method, &Method::POST, "POST, or POST ?repo=<path>", || {
                self.make_first_commit(query)
            }),
            "/api/file" => on(method, &Method::GET, "GET", || self.file_view(query)),
            "/api/image" => self.respond_image(method, query),
            "/api/file/commits" => on(method, &Method::GET, "GET ?path=<path>", || {
                self.file_commits(query)
            }),
            "/api/file/commit" => on(method, &Method::GET, "GET ?path=<path>&id=<commit>", || {
                self.file_commit(query)
            }),
            path if path == "/api/definitions" || path.starts_with("/api/definitions/") => {
                self.respond_definitions(path, method, query)
            }
            "/api/notes" => self.respond_notes(method, query, body),
            "/api/notes/resolve" => {
                on(
                    method,
                    &Method::POST,
                    "POST ?id=<note id> with no body",
                    || {
                        self.change_note(query, |repo, runner, id| {
                            // An ask's thread ends first, freeing its worktree; refused while
                            // it runs.
                            if notes::is_ask(repo, id)? {
                                runner.end_ask(id)?;
                            }

                            notes::resolve(repo, id)
                        })
                    },
                )
            }
            "/api/notes/reopen" => on(
                method,
                &Method::POST,
                "POST ?id=<note id> with no body",
                || self.change_note(query, |repo, _, id| notes::reopen(repo, id)),
            ),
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
            path @ ("/api/layout" | "/api/kept") => self.respond_kept(path, method, body),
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
            // The Hub's, Autopilot's, a lane's (`hub_routes.rs`) or a pull request's
            // (`pr_routes.rs`), or none.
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
        // What cannot be read is not "none": the page would offer what it cannot do.
        let is_local = repo.has_no_remote().unwrap_or(false) && repo.main_checkout().is_some();
        let head = if is_local { repo.head().ok() } else { None };
        let local_only = head.map(|head| LocalOnly { head });
        let info = RepoInfo {
            name: repo.name(),
            root: repo.root().to_string_lossy().into_owned(),
            branch: branch?,
            files,
            bench: self.bench.as_deref(),
            warning,
            memory_repo,
            local_only,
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

    /// The reply to `GET /api/file?path=<path>`: its lines, highlighted. Cached by its stamp.
    fn file_view(&self, query: &str) -> Result<Vec<u8>> {
        let path = &given(query, "path", "<percent-encoded path>")?;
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
    ) -> Result<Vec<u8>> {
        let id = given(query, "id", "<note id>")?;
        let (repo, runner) = self.repo_and_runner()?;

        Ok(to_json(&change(&repo, &runner, &id)?))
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
            .field("kept_file", &self.kept_file)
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
        let open = write(&self.project).take();

        let mut projects: Vec<Project> = open.into_iter().collect();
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

#[cfg(test)]
pub(crate) mod tests;
