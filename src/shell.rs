//! The window, the webview, and the URL scheme the page talks to.
//!
//! The page is served from `postil://localhost/`. It is compiled into the binary, and it
//! gets its data by `fetch` on the same scheme, which [`Site::respond`] (`site.rs`) answers
//! in this process, on the page workers this module starts ([`spawn_site_worker`]). No
//! socket is opened.
//!
//! One window shows one project at a time. Without one, the page shows the welcome screen
//! (open a folder, the recent projects, or a folder dropped on the window); opening another
//! project replaces the current one and the page reloads.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SendError, Sender};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use tao::dpi::LogicalPosition;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder, EventLoopProxy};
#[cfg(target_os = "macos")]
use tao::platform::macos::WindowBuilderExtMacOS;
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::{Theme, Window, WindowBuilder};
use wry::http::{Request, StatusCode};
use wry::{DragDropEvent, PageLoadEvent, WebView, WebViewBuilder};

use crate::dialog;
use crate::dictation::{self, Dictation, StartOptions};
use crate::error::{Error, Result};
#[cfg(target_os = "macos")]
use crate::menu::Command;
use crate::run::{Notify, Signals};
use crate::settings;
use crate::site::{Reply, Site, page_asset, reply, start_site};
use crate::sync::lock;

/// The `--canvas` colors of `ui/app.css`, painted behind the page so the window does not
/// flash white before the first frame.
const DARK_CANVAS: (u8, u8, u8, u8) = (0x14, 0x15, 0x18, 0xff);
const LIGHT_CANVAS: (u8, u8, u8, u8) = (0xf2, 0xf1, 0xee, 0xff);

/// How long a benchmark may take, from launch to its report, before it is ended as failed.
const BENCH_LIMIT: Duration = Duration::from_secs(120);

/// What the benchmark measured.
#[derive(Debug)]
pub struct BenchReport {
    /// From the start of [`bench()`] to the page reporting that the file is painted.
    pub launch_to_paint: Duration,
    /// The page's own measurements, as the JSON object `ui/bench.js` builds in `runBench`.
    pub page: String,
}

impl BenchReport {
    /// Why the run missed a budget the page checks, in words, or `None` when it kept every one:
    /// today the map's 200-node layout (`diagram` in `ui/bench.js`). A page report without that
    /// part, or one that cannot be read, misses it: the bench would otherwise pass unmeasured.
    pub fn over_budget(&self) -> Option<String> {
        let page: serde_json::Value = match serde_json::from_str(&self.page) {
            Ok(page) => page,
            Err(error) => return Some(format!("the page's report is not JSON: {error}")),
        };
        let diagram = &page["diagram"];
        match diagram["withinBudget"].as_bool() {
            Some(true) => None,
            Some(false) => Some(format!(
                "the 200-node map layout took {} ms, over its {} ms budget",
                diagram["layoutMs"], diagram["budgetMs"]
            )),
            None => Some("the page's report has no map layout time".to_owned()),
        }
    }
}

/// Opens the window and returns when it closes. With `dir`, the window opens on the
/// repository that contains it; without, on the welcome screen.
///
/// # Errors
///
/// Fails when `dir` is not inside a git working tree, or when the window, the webview or the
/// thread that answers the page cannot be created.
pub fn run(dir: Option<&Path>) -> Result<()> {
    serve(dir, None).map(|_| ())
}

/// Opens the window on the repository that contains `dir`, shows `file`, scrolls through
/// it, and returns the measurements.
///
/// `file` is relative to the repository root.
///
/// # Errors
///
/// As [`run`], [`Error::BenchInterrupted`] when the window closes first, and
/// [`Error::BenchTimedOut`] when the page has not reported within two minutes.
pub fn bench(dir: &Path, file: &str) -> Result<BenchReport> {
    serve(Some(dir), Some(file))?.ok_or(Error::BenchInterrupted)
}

/// Which action requested the native folder picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderPurpose {
    /// Open a repository as the active workspace project.
    Open,
    /// Add a monitored repository in Postil Hub.
    Hub,
}

/// What reaches the event loop: the page's messages (through `window.ipc.postMessage`),
/// folders dropped on the window, menu commands, and a nudge when a run changed.
#[derive(Debug)]
enum AppEvent {
    /// The pointer went down on the window's drag strip.
    DragWindow,
    /// The page opened a project and wants the window to fill the screen.
    Maximize,
    /// The page asked for the folder dialog (Open Folder or Hub Add Repo).
    ChooseFolder(FolderPurpose),
    /// The page confirmed quitting (Quit or Close Window from the menu, or the close button): no
    /// draft note would be lost.
    Quit,
    /// A folder (or file) was dropped on the window.
    Dropped(PathBuf),
    /// The page saved a theme setting, to apply to the window.
    SetTheme(settings::Theme),
    /// A menu command was chosen; the page carries it out.
    #[cfg(target_os = "macos")]
    Menu(crate::menu::Command),
    /// A run changed (`run.rs`); the page fetches what it has not seen.
    RunChanged,
    /// The Hub changed (`hub.rs`): a sync ended, an event was raised or read, Autopilot
    /// launched or was paused. The page reads the Hub again, or its badge.
    HubChanged,
    /// The benchmark's file is on screen.
    BenchPainted,
    /// The benchmark finished; the payload is its JSON report.
    BenchDone(String),
    /// The benchmark ran past [`BENCH_LIMIT`] without finishing.
    BenchTimedOut,
    /// The request thread has closed the site, so the app may exit ([`Job::Close`]).
    SiteClosed,
    /// The page asked to start native dictation with optional vocabulary hints.
    DictationStart(StartOptions),
    /// The page asked to stop dictation gracefully (delivering any pending final result).
    DictationStop,
    /// The page or window asked to cancel dictation immediately.
    DictationCancel,
    /// Native dictation produced an event for `window.postil.dictation`.
    DictationEvent(dictation::Event),
    /// Internal dictation callback marshaled back to the main event loop.
    DictationInternal(dictation::Internal),
}

impl AppEvent {
    /// Reads a message as the page (`ui/`) posts it.
    fn parse(body: &str) -> Option<Self> {
        match body {
            "drag" => Some(Self::DragWindow),
            "maximize" => Some(Self::Maximize),
            "choose-folder" => Some(Self::ChooseFolder(FolderPurpose::Open)),
            "choose-folder:hub" => Some(Self::ChooseFolder(FolderPurpose::Hub)),
            "quit" => Some(Self::Quit),
            "bench-painted" => Some(Self::BenchPainted),
            "theme:system" => Some(Self::SetTheme(settings::Theme::System)),
            "theme:light" => Some(Self::SetTheme(settings::Theme::Light)),
            "theme:dark" => Some(Self::SetTheme(settings::Theme::Dark)),
            "dictation:start" => Some(Self::DictationStart(StartOptions::default())),
            "dictation:stop" => Some(Self::DictationStop),
            "dictation:cancel" => Some(Self::DictationCancel),
            _ => {
                if let Some(json) = body.strip_prefix("dictation:start:") {
                    StartOptions::parse_json(json).map(Self::DictationStart)
                } else {
                    body.strip_prefix("bench:")
                        .map(|report| Self::BenchDone(report.to_owned()))
                }
            }
        }
    }
}

fn serve(dir: Option<&Path>, bench: Option<&str>) -> Result<Option<BenchReport>> {
    let started = Instant::now();
    let mut event_loop: EventLoop<AppEvent> = EventLoopBuilder::with_user_event().build();
    // The Hub's changes are told apart from the runs': a page with the Hub hidden reads only
    // its badge for them, and not at all for a run's every chunk.
    let (run_changed, run_nudged) = nudger(event_loop.create_proxy(), || AppEvent::RunChanged);
    let (hub_changed, hub_nudged) = nudger(event_loop.create_proxy(), || AppEvent::HubChanged);
    let signals = Signals {
        run: run_changed,
        hub: hub_changed,
    };
    let (site, settings) = start_site(dir, bench, signals)?;

    // tao unwraps the main screen when it makes the window: without one it would panic. Asked
    // only now, so a folder or a file that cannot be opened is named first, and before the
    // site's worker starts, so nothing runs for a window that will not open.
    if !has_screen() {
        return Err(Error::NoScreen);
    }

    let closed = event_loop.create_proxy();
    let jobs = spawn_site_worker(site, move || {
        // Fails only once the event loop is gone, when nobody waits for it.
        drop(closed.send_event(AppEvent::SiteClosed));
    })?;
    let window = match build_window(&event_loop, settings.theme(), bench.is_none()) {
        Ok(window) => window,
        Err(error) => {
            drop(jobs.send(Job::Close));

            return Err(error);
        }
    };
    if bench.is_some() {
        // Started from a terminal, the app is not made active, and its window can open behind
        // the terminal's. WebKit gives an occluded window no animation frames, which the
        // benchmark paces itself by, so it would wait for ever. macOS lets an app started
        // from a process in the background take no focus, so the window is also kept above
        // every other: nothing can cover it. A benchmark that still does not finish is ended
        // at its limit.
        window.set_always_on_top(true);
        window.set_focus();

        let proxy = event_loop.create_proxy();
        drop(
            std::thread::Builder::new()
                .name("bench-limit".to_owned())
                .spawn(move || {
                    std::thread::sleep(BENCH_LIMIT);
                    // Fails only once the event loop is gone: the benchmark ended first.
                    drop(proxy.send_event(AppEvent::BenchTimedOut));
                }),
        );
    }

    // The menu bar lives as long as this function, which is as long as the app.
    #[cfg(target_os = "macos")]
    let _menu = {
        let menu_proxy = event_loop.create_proxy();
        muda::MenuEvent::set_event_handler(Some(std::sync::Arc::new(
            move |event: muda::MenuEvent| {
                if let Some(command) = crate::menu::Command::from_id(event.id.as_ref()) {
                    // Fails only once the event loop is gone.
                    drop(menu_proxy.send_event(AppEvent::Menu(command)));
                }
            },
        )));
        crate::menu::install()
    };

    let committed = Rc::new(Cell::new(false));
    let webview = match build_webview(&event_loop, &window, jobs.clone(), Rc::clone(&committed)) {
        Ok(webview) => webview,
        Err(error) => {
            drop(jobs.send(Job::Close));

            return Err(error);
        }
    };

    // Start background Hub/Autopilot services only after both window and webview succeed so an
    // early creation failure never leaves orphaned background subprocesses.
    drop(jobs.send(Job::StartBackground));

    let dict_event_proxy = event_loop.create_proxy();
    let dict_internal_proxy = event_loop.create_proxy();
    let dictation = Dictation::new(dictation::Callbacks {
        on_event: Arc::new(move |event| {
            // Fails only once the event loop is gone.
            drop(dict_event_proxy.send_event(AppEvent::DictationEvent(event)));
        }),
        on_internal: Arc::new(move |internal| {
            // Fails only once the event loop is gone.
            drop(dict_internal_proxy.send_event(AppEvent::DictationInternal(internal)));
        }),
    });

    let mut app = App {
        page: Page {
            webview: &webview,
            committed: &committed,
            quit: event_loop.create_proxy(),
        },
        window: &window,
        jobs: &jobs,
        run_nudged: &run_nudged,
        hub_nudged: &hub_nudged,
        dictation,
        started,
        quit_by: None,
        launch_to_paint: None,
        report: None,
        bench_timed_out: false,
    };
    event_loop.run_return(|event, _, control_flow| on_event(&mut app, event, control_flow));
    app.dictation.cancel();

    let report = app.report;
    let timed_out = app.bench_timed_out && report.is_none();

    // The webview draws into the window, so it goes first. The request thread is not joined:
    // it has closed the site, or the quit deadline passed (`QUIT_WAIT`) with the site still
    // open, and a request it may be on would wait for this thread's run loop, which has
    // stopped. The process ending stops it.
    //
    // A request still unanswered, on a worker or dropped after the close, holds its own
    // reference to the native webview. If it let go last, the webview would be freed off the
    // main thread, which AppKit does not allow. One reference is kept until the process ends,
    // as wry did itself before 0.58.
    #[cfg(target_os = "macos")]
    objc2::rc::Retained::into_raw(wry::WebViewExtMacOS::webview(&webview));
    drop(webview);
    drop(window);
    if timed_out {
        return Err(Error::BenchTimedOut {
            limit: BENCH_LIMIT.as_secs(),
        });
    }

    Ok(report)
}

/// A notifier that sends `event` to the event loop, which tells the page ([`tell_page`]), and
/// the flag it sets from a nudge until the page is told: an agent streams its reply in many
/// small parts, and the page fetches everything new at once, so one call covers them all.
fn nudger(proxy: EventLoopProxy<AppEvent>, event: fn() -> AppEvent) -> (Notify, Arc<AtomicBool>) {
    let pending = Arc::new(AtomicBool::new(false));
    let nudged = Arc::clone(&pending);
    let notify: Notify = Arc::new(move || {
        // A nudge is skipped only when the swap reads `true`: a call is pending, and the
        // event loop clears the flag before it calls the page, whose fetch then sees what was
        // recorded before this swap. SeqCst puts the swap and that store in one order, so a
        // swap that read `true` came before the store, and the fetch after it.
        if !nudged.swap(true, Ordering::SeqCst) {
            // Fails only once the event loop is gone, when no page is left to tell.
            drop(proxy.send_event(event()));
        }
    });

    (notify, pending)
}

/// Calls `window.postil.<hook>()`, the page's hook for a nudge, and clears the nudge's
/// `pending` flag ([`nudger`]).
fn tell_page(page: &Page<'_>, pending: &AtomicBool, hook: &str) {
    // Cleared before the page is told, so a change during its fetch nudges again.
    pending.store(false, Ordering::SeqCst);
    // A page that has not loaded yet fetches everything when it starts. Fails only when the
    // webview is being torn down.
    drop(
        page.webview
            .evaluate_script(&format!("window.postil?.{hook}?.()")),
    );
}

/// What the event loop's handler ([`on_event`]) reads and changes while the window is open.
#[derive(Debug)]
struct App<'a> {
    page: Page<'a>,
    window: &'a Window,
    jobs: &'a Sender<Job>,
    /// Set by the notifier when a run changed, until the page is told (see [`nudger`]).
    run_nudged: &'a AtomicBool,
    /// As `run_nudged`, when the Hub changed.
    hub_nudged: &'a AtomicBool,
    /// On-device dictation controller, owned strictly on the main thread.
    dictation: Dictation,
    /// When `serve` started, for the benchmark's launch-to-paint time.
    started: Instant,
    /// Set by the first quit: the event loop exits by then even if the site never closes.
    quit_by: Option<Instant>,
    launch_to_paint: Option<Duration>,
    /// The benchmark's report, once the page sent it.
    report: Option<BenchReport>,
    /// Whether the benchmark ran past [`BENCH_LIMIT`] and was ended.
    bench_timed_out: bool,
}

/// Handles one event of the event loop.
fn on_event(app: &mut App<'_>, event: Event<'_, AppEvent>, control_flow: &mut ControlFlow) {
    *control_flow = waiting(app.quit_by);
    match event {
        // The close button does what Close Window does, so a draft note stops it too.
        Event::WindowEvent {
            event: WindowEvent::CloseRequested,
            ..
        } => ask_page(&app.page, "close-window", Unanswered::Quit),
        Event::UserEvent(AppEvent::Quit) => {
            app.dictation.cancel();
            // Gone from the screen at once: closing the site can take a while (a slow git
            // call queued ahead of it, the snapshot after a live run).
            app.window.set_visible(false);
            close_site(app.jobs, &mut app.quit_by, control_flow);
        }
        Event::WindowEvent {
            event: WindowEvent::Focused(false),
            ..
        } => app.dictation.on_focus_lost(),
        Event::UserEvent(AppEvent::SiteClosed) => *control_flow = ControlFlow::Exit,
        // The system switched between light and dark while the window follows it.
        Event::WindowEvent {
            event: WindowEvent::ThemeChanged(theme),
            ..
        } => drop(app.page.webview.set_background_color(canvas_color(theme))),
        Event::UserEvent(AppEvent::DragWindow) => {
            // Fails when the pointer button is already up again: there is then nothing
            // to drag.
            drop(app.window.drag_window());
        }
        Event::UserEvent(AppEvent::Maximize) => app.window.set_maximized(true),
        Event::UserEvent(AppEvent::ChooseFolder(purpose)) => {
            if let Some(folder) = dialog::choose_folder() {
                match purpose {
                    FolderPurpose::Open => offer_folder(app.page.webview, &folder),
                    FolderPurpose::Hub => offer_hub_folder(app.page.webview, &folder),
                }
            }
        }
        Event::UserEvent(AppEvent::Dropped(path)) => offer_folder(app.page.webview, &path),
        Event::UserEvent(AppEvent::SetTheme(theme)) => {
            app.window.set_theme(window_theme(theme));
            // Behind the page, seen where it has not painted yet, such as during a resize.
            // Fails only when the webview is being torn down.
            drop(
                app.page
                    .webview
                    .set_background_color(canvas_color(app.window.theme())),
            );
        }
        #[cfg(target_os = "macos")]
        Event::UserEvent(AppEvent::Menu(command)) => {
            // The app must stay closable whatever state the page is in. The cost: an
            // exception in the page's draft guard quits and loses the draft, accepted over
            // a window that cannot be closed.
            let unanswered = match command {
                Command::CloseWindow | Command::Quit => Unanswered::Quit,
                Command::OpenFolder
                | Command::SwitchProject
                | Command::GoToFile
                | Command::Settings
                | Command::Usage
                | Command::SetupWizard
                | Command::CheckForUpdates
                | Command::FocusMode
                | Command::Files
                | Command::Map
                | Command::MapMarkers => Unanswered::Ignore,
            };
            ask_page(&app.page, command.id(), unanswered);
        }
        Event::UserEvent(AppEvent::RunChanged) => {
            tell_page(&app.page, app.run_nudged, "runChanged");
        }
        Event::UserEvent(AppEvent::HubChanged) => {
            tell_page(&app.page, app.hub_nudged, "hubChanged");
        }
        Event::UserEvent(AppEvent::DictationStart(options)) => app.dictation.start(options),
        Event::UserEvent(AppEvent::DictationStop) => app.dictation.stop(),
        Event::UserEvent(AppEvent::DictationCancel) => app.dictation.cancel(),
        Event::UserEvent(AppEvent::DictationInternal(internal)) => {
            app.dictation.handle_internal(internal);
        }
        Event::UserEvent(AppEvent::DictationEvent(event)) => {
            let json =
                serde_json::to_string(&event).expect("a dictation event always serializes to JSON");
            // Fails only when the webview is being torn down.
            drop(
                app.page
                    .webview
                    .evaluate_script(&format!("window.postil?.dictation?.emit?.({json})")),
            );
        }
        Event::UserEvent(AppEvent::BenchPainted) => {
            app.launch_to_paint = Some(app.started.elapsed());
        }
        Event::UserEvent(AppEvent::BenchTimedOut) => {
            if app.report.is_none() && !app.bench_timed_out {
                app.bench_timed_out = true;
                close_site(app.jobs, &mut app.quit_by, control_flow);
            }
        }
        Event::UserEvent(AppEvent::BenchDone(page)) => {
            app.report = Some(BenchReport {
                // The page posts `bench-painted` before `bench:`; if it somehow did
                // not, the time until now is the honest upper bound.
                launch_to_paint: app.launch_to_paint.unwrap_or_else(|| app.started.elapsed()),
                page,
            });
            close_site(app.jobs, &mut app.quit_by, control_flow);
        }
        _ => {}
    }
}

/// How a page worker hands an answer back: to wry's responder in the app, to a channel
/// in the tests.
type Answer = Box<dyn FnOnce(Reply) + Send>;

/// What the dispatcher thread is asked to do ([`spawn_site_worker`]).
#[expect(
    clippy::large_enum_variant,
    reason = "a handful of jobs is queued at a time; boxing would save a few hundred bytes"
)]
enum Job {
    /// Answer a request from the page.
    Answer(Request<Vec<u8>>, Answer),
    /// Start Hub scheduler, Autopilot, and background services once the window/webview exist.
    StartBackground,
    /// Drop the site, which stops the agent of a run under way, then say so. Later requests
    /// are dropped unanswered: the page is closing.
    Close,
}

impl fmt::Debug for Job {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Answer(request, _) => f
                .debug_tuple("Answer")
                .field(&request.uri())
                .finish_non_exhaustive(),
            Self::StartBackground => f.write_str("StartBackground"),
            Self::Close => f.write_str("Close"),
        }
    }
}

/// Routes that call `gh` over the network or run heavy git/worktree/search operations, sent to
/// their own worker pool so they never head-of-line block fast local reads or interactive
/// control actions (`/api/file`, `/api/notes`, `/api/run/cancel`, `/api/run/permission`, ...).
fn is_slow_route(request: &Request<Vec<u8>>) -> bool {
    let path = request.uri().path();
    let method = request.method();

    if (path.starts_with("/api/pr/") && path != "/api/pr/draft-comments")
        || path.starts_with("/api/thread/pr")
    {
        return true;
    }

    if method == wry::http::Method::DELETE && path == "/api/notes" {
        return true;
    }

    let is_post = method == wry::http::Method::POST;

    matches!(
        (is_post, path),
        (
            true,
            "/api/hub/sync"
                | "/api/hub/evaluate"
                | "/api/hub/issues"
                | "/api/hub/issues/close"
                | "/api/hub/repos"
                | "/api/hub/events/read"
                | "/api/plans/turn"
                | "/api/plans/judge"
                | "/api/plans/publish"
                | "/api/open"
                | "/api/init"
                | "/api/open-editor"
                | "/api/update/check"
                | "/api/update/install"
                | "/api/analysis"
                | "/api/analysis/update"
                | "/api/analysis/check"
                | "/api/analysis/start-over"
                | "/api/memory/draft"
                | "/api/notes/resolve"
                | "/api/lane/start"
                | "/api/lane/resolve-conflicts"
                | "/api/lane/gate/approve"
                | "/api/lane/gate/revise"
                | "/api/lane/gate/discard"
                | "/api/lane/retry"
                | "/api/work/delete"
                | "/api/work/clear-done"
                | "/api/run"
                | "/api/run/ask"
                | "/api/run/follow"
                | "/api/run/review"
                | "/api/thread/apply"
                | "/api/thread/discard"
                | "/api/thread/fix-ci"
                | "/api/thread/resolve-conflicts"
                | "/api/thread/take-back-merge"
                | "/api/thread/address-comments"
                | "/api/usage/refresh"
                | "/api/highlight/batch"
        ) | (
            false,
            "/api/hub"
                | "/api/search"
                | "/api/working-diff"
                | "/api/file/commits"
                | "/api/file/commit"
                | "/api/image"
                | "/api/welcome/quote"
                | "/api/run/changes"
                | "/api/run/preview"
                | "/api/run/uncommitted"
                | "/api/analysis"
        )
    )
}

/// How long `Job::Close` waits for in-flight workers to finish before running `site.shutdown()`,
/// so a hung `gh` or git call on either pool never prevents live agents and `hippius-mem` from
/// being shut down cleanly within [`QUIT_WAIT`].
const WORKER_DRAIN_WAIT: Duration = Duration::from_secs(2);

/// A request queued for a pool of page workers, with the way to answer it.
type Queued = (Request<Vec<u8>>, Answer);

/// Starts `count` page workers named after `prefix`, which answer the requests sent to the
/// returned sender until it is dropped and the queue is empty. The returned receiver is never
/// sent anything: each worker holds its sender until its thread ends, a panic included, so it
/// disconnects once every worker is done ([`wait_for_workers`]).
fn spawn_worker_pool(
    site: &Arc<Site>,
    prefix: &str,
    count: usize,
) -> Result<(Sender<Queued>, Receiver<()>)> {
    let (tx, rx) = mpsc::channel::<Queued>();
    let rx = Arc::new(std::sync::Mutex::new(rx));
    let (working, done) = mpsc::channel::<()>();
    for index in 0..count {
        let site = Arc::clone(site);
        let rx = Arc::clone(&rx);
        let working = working.clone();
        thread::Builder::new()
            .name(format!("{prefix}-{index}"))
            .spawn(move || {
                let _working = working;
                loop {
                    let next = lock(&rx).recv();
                    let Ok((request, answer)) = next else {
                        break;
                    };
                    answer(site.respond(&request));
                }
            })
            .map_err(Error::SpawnWorker)?;
    }

    Ok((tx, done))
}

/// Waits until `deadline` for the workers of a pool whose sender was dropped to answer what was
/// queued and end: `done` is their pool's receiver ([`spawn_worker_pool`]).
fn wait_for_workers(done: &Receiver<()>, deadline: Instant) {
    let left = deadline.saturating_duration_since(Instant::now());
    // Nothing is sent: this returns when the last worker drops its sender, or at the deadline.
    let ended = done.recv_timeout(left);
    debug_assert!(
        ended.is_err(),
        "a page worker sent on the channel it only holds"
    );
}

/// Starts the threads that answer the page's requests and returns the way to send them jobs.
/// A dispatcher thread owns `site` and hands each request to one of two pools of four page
/// workers, the slow routes to their own ([`is_slow_route`]); on [`Job::Close`] it stops taking
/// requests, waits for the workers ([`WORKER_DRAIN_WAIT`]), shuts the site down
/// ([`Site::shutdown`]), then calls `closed`.
///
/// wry calls the URL scheme handler on the main thread, and answering there would stop the
/// window (input, redraws, Stop) for as long as git, a file read or highlighting takes, so
/// the handler only queues the request. Four workers a pool rather than one, so a slow request (a
/// big file's highlighting, a commit) does not hold the others; rather than one per request,
/// so a burst of fetches does not start a burst of threads. Requests can therefore be
/// answered out of order: `Site` guards its state with locks (its project is behind an
/// `RwLock`, a settings save under `settings_lock`), and the page sends saves of one kind one
/// at a time (`ui/dom.js`, `latestOnly`). The queue is unbounded: its sender is the page's
/// fetches, a handful at a time, and a bounded queue that filled up would block the main
/// thread.
///
/// An answer may come from any thread (wry's `RequestAsyncResponder` exists for that), but
/// WebKit delivers it on the main thread's run loop and waits for that. So the main thread
/// must never wait for this one while its run loop is stopped: the site is closed by a job
/// while the event loop still runs, and the event loop exits once `closed` tells it.
fn spawn_site_worker(site: Site, closed: impl Fn() + Send + 'static) -> Result<Sender<Job>> {
    const FAST_WORKERS: usize = 4;
    const SLOW_WORKERS: usize = 4;

    let site = Arc::new(site);
    let (fast_tx, fast_done) = spawn_worker_pool(&site, "page-worker", FAST_WORKERS)?;
    let (slow_tx, slow_done) = spawn_worker_pool(&site, "page-io-worker", SLOW_WORKERS)?;

    let (sender, jobs) = mpsc::channel::<Job>();
    thread::Builder::new()
        .name("page-requests".to_owned())
        .spawn(move || {
            let mut site = Some(site);
            let mut fast_tx = Some(fast_tx);
            let mut slow_tx = Some(slow_tx);
            for job in jobs {
                match job {
                    Job::Answer(request, answer) => {
                        // After a close the request is dropped unanswered: answering goes
                        // through the main run loop, which may have stopped by then.
                        let tx = if is_slow_route(&request) {
                            slow_tx.as_ref()
                        } else {
                            fast_tx.as_ref()
                        };
                        if let Some(tx) = tx {
                            drop(tx.send((request, answer)));
                        }
                    }
                    Job::StartBackground => {
                        if let Some(site) = site.as_ref() {
                            site.start_background_services();
                        }
                    }
                    Job::Close => {
                        drop(fast_tx.take());
                        drop(slow_tx.take());

                        // Bound draining of BOTH pools so a stuck worker on either cannot
                        // prevent `site.shutdown()` from terminating live agents and
                        // `hippius-mem` well within `QUIT_WAIT`.
                        let deadline = Instant::now() + WORKER_DRAIN_WAIT;
                        wait_for_workers(&fast_done, deadline);
                        wait_for_workers(&slow_done, deadline);

                        // Closed here, not by the drop: a background service may hold the
                        // site a moment longer, past the app's exit.
                        if let Some(site) = site.take() {
                            site.shutdown();
                        }

                        closed();
                    }
                }
            }
        })
        .map_err(Error::SpawnWorker)?;

    Ok(sender)
}

/// How the event loop waits for its next event: until `quit_by` once the app is quitting, and
/// past it not at all.
fn waiting(quit_by: Option<Instant>) -> ControlFlow {
    match quit_by {
        Some(deadline) if Instant::now() >= deadline => ControlFlow::Exit,
        Some(deadline) => ControlFlow::WaitUntil(deadline),
        None => ControlFlow::Wait,
    }
}

/// How long quitting waits for the request thread to close the site before the app exits
/// anyway. Closing stops a run's agent and takes the snapshot after the run (seconds for a
/// large tree: 3.5 s measured for a 200 MB untracked file, docs/design.md), after any request
/// queued ahead of it. Arbitrary above that: long enough for those, short enough that a
/// request stuck on a dead network volume does not keep a hidden app running. Exiting at the
/// deadline can leave that run's agent behind; accepted over an app that never quits.
const QUIT_WAIT: Duration = Duration::from_secs(10);

/// How long Close or Quit waits for the page to answer that it took the command before the
/// app quits anyway (`ask_page`). The page answers as soon as its script runs (the command
/// itself goes on after the answer, a draft's question included), which waits for whatever the
/// page is busy with: a large diagram's layout or a long file's colours take seconds. So the
/// wait is far past any work the page does, which would otherwise lose a draft note the page
/// never got to ask about, and still lets a page stuck in a loop close.
const PAGE_ANSWER_WAIT: Duration = Duration::from_secs(30);

/// Asks the request thread to close the site; the event loop exits once it has
/// ([`AppEvent::SiteClosed`]), at `quit_by` (set to [`QUIT_WAIT`] from the first ask), or at
/// once when that thread is gone. Asking twice is harmless: the second close finds no site
/// and says so again.
fn close_site(jobs: &Sender<Job>, quit_by: &mut Option<Instant>, control_flow: &mut ControlFlow) {
    if jobs.send(Job::Close).is_err() {
        *control_flow = ControlFlow::Exit;
        return;
    }
    let deadline = *quit_by.get_or_insert_with(|| Instant::now() + QUIT_WAIT);
    *control_flow = ControlFlow::WaitUntil(deadline);
}

/// Which drags over the window are the app's. A drag that carries files is: the webview
/// would navigate to a dropped file. Any other drag (text into the note composer) is left to
/// the webview, so the handler answers `true` only while files are over the window.
#[derive(Debug, Default)]
struct FileDrag {
    /// Whether the drag now over the window carries files.
    carries_files: bool,
}

/// What the drag handler does with one event.
#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq, Eq))]
enum DragOutcome {
    /// Leave the event to the webview.
    Pass,
    /// Keep the event from the webview.
    Take,
    /// Keep the drop from the webview and open this path: the first folder dropped, else the
    /// first file, which the page reports as not a folder.
    Open(PathBuf),
}

impl FileDrag {
    fn handle(&mut self, event: DragDropEvent) -> DragOutcome {
        let take_if = |files| {
            if files {
                DragOutcome::Take
            } else {
                DragOutcome::Pass
            }
        };
        match event {
            DragDropEvent::Enter { paths, .. } => {
                self.carries_files = !paths.is_empty();
                take_if(self.carries_files)
            }
            DragDropEvent::Over { .. } => take_if(self.carries_files),
            DragDropEvent::Drop { paths, .. } => {
                self.carries_files = false;
                // A project is one folder: the first folder dropped opens, or, when only files
                // were dropped, the first file, which the page then reports as not a folder.
                paths
                    .iter()
                    .find(|path| path.is_dir())
                    .or_else(|| paths.first())
                    .map_or(DragOutcome::Pass, |path| DragOutcome::Open(path.clone()))
            }
            DragDropEvent::Leave => take_if(std::mem::take(&mut self.carries_files)),
            _ => DragOutcome::Pass,
        }
    }
}

/// Hands a chosen or dropped folder to the page, which opens it through `/api/open`: the
/// page decides what to show for a folder that is not a repository.
fn offer_folder(webview: &WebView, folder: &Path) {
    let path = serde_json::to_string(&folder.to_string_lossy())
        .expect("a string always serializes to JSON");
    // Fails only when the webview is being torn down, when there is no page to tell.
    drop(webview.evaluate_script(&format!("window.postil?.openFolder({path})")));
}

/// Hands a folder chosen for Postil Hub to the page without routing through `openFolder`.
fn offer_hub_folder(webview: &WebView, folder: &Path) {
    let path = serde_json::to_string(&folder.to_string_lossy())
        .expect("a string always serializes to JSON");
    // Fails only when the webview is being torn down, when there is no page to tell.
    drop(webview.evaluate_script(&format!("window.postil?.addHubFolder({path})")));
}

/// The webview that shows the page in `window`, its requests sent to `jobs` (see
/// [`spawn_site_worker`]). It sets `committed` once the page's first navigation commits (see
/// [`Page`]).
fn build_webview(
    event_loop: &EventLoop<AppEvent>,
    window: &Window,
    jobs: Sender<Job>,
    committed: Rc<Cell<bool>>,
) -> Result<WebView> {
    let page_proxy = event_loop.create_proxy();
    let drop_proxy = event_loop.create_proxy();
    let load_proxy = event_loop.create_proxy();
    let file_drag = RefCell::new(FileDrag::default());

    WebViewBuilder::new()
        .with_background_color(canvas_color(window.theme()))
        .with_asynchronous_custom_protocol("postil".to_owned(), move |_webview, request, answer| {
            // The page's own files are static bytes, answered here (owner decision D1 in
            // docs/review-2026-11-23.md): a page reload is never queued behind a slow request.
            if *request.method() == wry::http::Method::GET
                && let Some(asset) = page_asset(request.uri().path())
            {
                answer.respond(asset);
                return;
            }
            let answer: Answer = Box::new(move |reply| answer.respond(reply));
            // Fails only when the request thread is gone, which in a debug build means it
            // panicked (a release build aborts on a panic): the request is then answered here,
            // so the page shows an error instead of waiting forever.
            if let Err(SendError(Job::Answer(_, answer))) = jobs.send(Job::Answer(request, answer))
            {
                let problem = "the thread that answers the page stopped; restart Postil";
                answer(reply(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "text/plain",
                    problem.as_bytes(),
                ));
            }
        })
        .with_ipc_handler(move |message| {
            let event = AppEvent::parse(message.body());
            // The page and this handler are compiled into one binary, so a message that
            // does not parse is a bug in one of them.
            debug_assert!(event.is_some(), "unknown page message");
            if let Some(event) = event {
                // Sending fails only once the event loop is gone, when nobody is left to
                // act on the message.
                drop(page_proxy.send_event(event));
            }
        })
        .with_drag_drop_handler(move |event| {
            match file_drag.borrow_mut().handle(event) {
                DragOutcome::Pass => false,
                DragOutcome::Take => true,
                DragOutcome::Open(path) => {
                    // As above: fails only once the event loop is gone.
                    drop(drop_proxy.send_event(AppEvent::Dropped(path)));
                    true
                }
            }
        })
        // The page never navigates. Should it ever be sent elsewhere, the other origin must
        // not reach the `postil://` handlers, which read and write the repository. An https
        // link (a thread's pull request) opens in the default browser instead; `open` returns
        // once it has handed the URL over, and is waited for off the event loop.
        .with_navigation_handler(|url| {
            if url.starts_with("https://") {
                let opened = thread::Builder::new()
                    .name("open-link".to_owned())
                    .spawn(move || drop(process::Command::new("/usr/bin/open").arg(url).status()));
                // No thread: the link does nothing, as any other would.
                drop(opened);
                return false;
            }
            url.starts_with("postil://localhost/")
        })
        .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
        // On macOS, wry fires `Started` from `didCommitNavigation`, before it runs the scripts
        // it queued and stops queueing (wry 0.57.3, `wkwebview/navigation.rs`,
        // `did_commit_navigation`); its docs say only "started loading", and other platforms'
        // backends are unchecked. `ask_page` relies on that order, and no test can check it
        // without a window: recheck it when bumping wry or adding a platform.
        .with_on_page_load_handler(move |event, _| {
            if matches!(event, PageLoadEvent::Started) {
                committed.set(true);
                // Switching or reloading a project stops any active dictation and releases the
                // microphone.
                drop(load_proxy.send_event(AppEvent::DictationCancel));
            }
        })
        .with_url("postil://localhost/")
        .build(window)
        .map_err(Error::Webview)
}

/// What to do when the page does not carry out a command it was asked to.
#[derive(Debug, Clone, Copy)]
enum Unanswered {
    /// Quit anyway: for Quit and Close Window, so the app can always be closed.
    Quit,
    /// Nothing: the command was only a convenience.
    #[cfg_attr(
        all(not(target_os = "macos"), not(test)),
        expect(dead_code, reason = "only the macOS menu bar sends such commands")
    )]
    Ignore,
}

/// The page, for [`ask_page`].
struct Page<'a> {
    webview: &'a WebView,
    /// Whether the page's first navigation has committed. Until then wry's macOS backend
    /// queues a script and drops its callback (wry 0.57.3, `wkwebview::eval`), so an answer
    /// could never come.
    committed: &'a Cell<bool>,
    /// Sends `AppEvent::Quit` when the page cannot answer.
    quit: EventLoopProxy<AppEvent>,
}

impl fmt::Debug for Page<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The webview is left out: wry's `WebView` has no `Debug`.
        f.debug_struct("Page")
            .field("committed", &self.committed)
            .field("quit", &self.quit)
            .finish_non_exhaustive()
    }
}

/// Whether the page's answer to a command (`done`: it ran to the end), or the wait for one
/// running out (`done` false), quits the app. The first of the two to come decides and marks
/// `decided`; the other decides nothing. Only a command left undone that quits when unanswered
/// quits.
fn decides_to_quit(decided: &AtomicBool, done: bool, unanswered: Unanswered) -> bool {
    !decided.swap(true, Ordering::AcqRel) && !done && matches!(unanswered, Unanswered::Quit)
}

/// Asks the page to carry out the menu command `id` (`window.postil.menu` in ui/app.js), so
/// its guards apply, such as a draft note stopping Quit; the page posts `quit` itself when
/// nothing stops it.
///
/// The script ends in `true`, which WebKit hands back only when it ran to the end. An
/// exception, a page whose app.js did not load (no `window.postil`), or a web content process
/// that is gone hands back an empty string instead, and `unanswered` decides. Before the
/// page's first navigation commits there is no answer to wait for, and no draft note to
/// protect either (app.js has not run), so `unanswered` decides at once. A page that never
/// answers (its script stuck in a loop) cannot keep the app open: a command that quits when
/// unanswered quits after [`PAGE_ANSWER_WAIT`] with no answer.
fn ask_page(page: &Page<'_>, id: &'static str, unanswered: Unanswered) {
    let proxy = page.quit.clone();

    // Set by whichever comes first, the answer or the wait's end; the other does nothing.
    let decided = Arc::new(AtomicBool::new(false));
    let carried_out = {
        let decided = Arc::clone(&decided);
        move |done: bool| {
            if decides_to_quit(&decided, done, unanswered) {
                // Fails only once the event loop is gone, when the app is quitting anyway.
                drop(proxy.send_event(AppEvent::Quit));
            }
        }
    };
    if !page.committed.get() {
        carried_out(false);

        return;
    }

    if matches!(unanswered, Unanswered::Quit) {
        let proxy = page.quit.clone();
        let decided = Arc::clone(&decided);
        // Without a thread to wait, the app quits only on an answer: as before.
        drop(
            thread::Builder::new()
                .name("page-answer-wait".to_owned())
                .spawn(move || {
                    thread::sleep(PAGE_ANSWER_WAIT);
                    if decides_to_quit(&decided, false, Unanswered::Quit) {
                        drop(proxy.send_event(AppEvent::Quit));
                    }
                }),
        );
    }

    // `id` is one of the fixed ASCII command names, safe inside quotes.
    let script = format!("window.postil.menu(\"{id}\"); true");
    let err_proxy = page.quit.clone();
    let err_decided = Arc::clone(&decided);
    let answered = move |answer: String| carried_out(answer == "true");
    // If dispatching the script fails immediately (e.g. webview teardown), do not stall for
    // `PAGE_ANSWER_WAIT` before quitting.
    if page
        .webview
        .evaluate_script_with_callback(&script, answered)
        .is_err()
        && decides_to_quit(&err_decided, false, unanswered)
    {
        drop(err_proxy.send_event(AppEvent::Quit));
    }
}

/// The colour painted behind the page in `theme`: the page's `--canvas`.
fn canvas_color(theme: Theme) -> (u8, u8, u8, u8) {
    match theme {
        Theme::Dark => DARK_CANVAS,
        _ => LIGHT_CANVAS,
    }
}

/// The window appearance for a theme setting; `None` follows the system.
fn window_theme(theme: settings::Theme) -> Option<Theme> {
    match theme {
        settings::Theme::System => None,
        settings::Theme::Light => Some(Theme::Light),
        settings::Theme::Dark => Some(Theme::Dark),
    }
}

/// Whether there is a display to put a window on. There is none without a window server: over
/// SSH, in a sandbox, or under a launch daemon. Asked after the event loop is built, which
/// connects to the window server if there is one.
#[cfg(target_os = "macos")]
fn has_screen() -> bool {
    objc2::MainThreadMarker::new()
        .is_some_and(|main_thread| objc2_app_kit::NSScreen::mainScreen(main_thread).is_some())
}

/// Off macOS the windowing library reports a missing display itself, as an error.
#[cfg(not(target_os = "macos"))]
fn has_screen() -> bool {
    true
}

/// Builds the window. Its appearance also sets the page's: WebKit answers the page's
/// `prefers-color-scheme` from the window, so `ui/app.css` needs no theme of its own.
///
/// `maximized` fills the screen on start (left `false` for `--bench`, which keeps the fixed
/// 1440 x 900 viewport for repeatable timings).
fn build_window(
    event_loop: &EventLoop<AppEvent>,
    theme: settings::Theme,
    maximized: bool,
) -> Result<Window> {
    let builder = WindowBuilder::new()
        .with_theme(window_theme(theme))
        .with_title("Postil")
        .with_inner_size(LogicalSize::new(1440.0, 900.0))
        .with_maximized(maximized);

    // No title bar: the page draws up to the top edge and the window buttons sit centered in the
    // page's 56 px top bar (ui/styles/cockpit.css, `.top-bar`), 18 px in and 22 px down.
    #[cfg(target_os = "macos")]
    let builder = builder
        .with_titlebar_transparent(true)
        .with_fullsize_content_view(true)
        .with_title_hidden(true)
        .with_traffic_light_inset(LogicalPosition::new(18.0, 22.0));

    builder.build(event_loop).map_err(Error::Window)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn the_first_of_the_answer_and_the_wait_decides_and_only_an_undone_quit_quits() {
        let fresh = AtomicBool::new;
        // The page carried it out: nothing to do, and a wait ending later does not quit.
        let decided = fresh(false);
        assert!(!decides_to_quit(&decided, true, Unanswered::Quit));
        assert!(!decides_to_quit(&decided, false, Unanswered::Quit));

        // No answer, or one that failed: Quit quits, once.
        let decided = fresh(false);
        assert!(decides_to_quit(&decided, false, Unanswered::Quit));
        assert!(!decides_to_quit(&decided, false, Unanswered::Quit));
        assert!(!decides_to_quit(&decided, true, Unanswered::Quit));

        // A command that is only a convenience never quits.
        assert!(!decides_to_quit(&fresh(false), false, Unanswered::Ignore));
    }
    use crate::site::tests::{
        APP_CSS, TempRepo, plain_folder, post_note, run_site, send, wait_for,
    };

    fn drag(paths: &[&Path]) -> Vec<PathBuf> {
        paths.iter().map(|path| path.to_path_buf()).collect()
    }

    #[test]
    fn a_bench_over_the_map_layout_budget_or_without_it_fails() {
        let report = |page: &str| BenchReport {
            launch_to_paint: Duration::ZERO,
            page: page.to_owned(),
        };

        let within = r#"{"diagram": {"layoutMs": 31, "budgetMs": 150, "withinBudget": true}}"#;
        assert_eq!(report(within).over_budget(), None);

        let over = r#"{"diagram": {"layoutMs": 180, "budgetMs": 150, "withinBudget": false}}"#;
        assert_eq!(
            report(over).over_budget().as_deref(),
            Some("the 200-node map layout took 180 ms, over its 150 ms budget")
        );
        assert!(
            report(r#"{"frames": 300}"#).over_budget().is_some(),
            "unmeasured"
        );
        assert!(report("not json").over_budget().is_some());
    }

    #[test]
    fn only_drags_that_carry_files_are_taken_from_the_webview() {
        let folder = plain_folder("drag");
        let file = folder.join("a.txt");
        fs::write(&file, "x").unwrap();

        let position = (0, 0);
        let mut drags = FileDrag::default();
        let over = DragDropEvent::Over { position };
        let enter = |paths| DragDropEvent::Enter { paths, position };
        let dropped = |paths| DragDropEvent::Drop { paths, position };

        // Text dragged into the composer: no paths, left to the webview throughout.
        assert_eq!(drags.handle(enter(Vec::new())), DragOutcome::Pass);
        assert_eq!(drags.handle(over.clone()), DragOutcome::Pass);

        // Files: taken from entering to leaving, and not after.
        assert_eq!(drags.handle(enter(drag(&[&file]))), DragOutcome::Take);
        assert_eq!(drags.handle(over.clone()), DragOutcome::Take);
        assert_eq!(drags.handle(DragDropEvent::Leave), DragOutcome::Take);
        assert_eq!(drags.handle(over.clone()), DragOutcome::Pass);

        // A drop opens the first folder among the items, else the first item, and ends the
        // drag: a later event is the webview's again.
        drags.handle(enter(drag(&[&file, &folder])));
        assert_eq!(
            drags.handle(dropped(drag(&[&file, &folder]))),
            DragOutcome::Open(folder.clone())
        );
        assert_eq!(drags.handle(over), DragOutcome::Pass);
        assert_eq!(
            drags.handle(dropped(drag(&[&file]))),
            DragOutcome::Open(file.clone())
        );
        assert_eq!(drags.handle(dropped(Vec::new())), DragOutcome::Pass);
        drop(fs::remove_dir_all(&folder));
    }

    #[test]
    fn a_bench_that_times_out_says_how_long_it_waited_and_what_to_check() {
        let error = Error::BenchTimedOut {
            limit: BENCH_LIMIT.as_secs(),
        }
        .to_string();
        assert!(
            error.contains("within 120 s") && error.contains("window on screen"),
            "{error}"
        );
    }

    #[test]
    fn page_messages_parse_as_the_page_posts_them() {
        assert!(matches!(
            AppEvent::parse("drag"),
            Some(AppEvent::DragWindow)
        ));
        assert!(matches!(
            AppEvent::parse("maximize"),
            Some(AppEvent::Maximize)
        ));
        assert!(matches!(
            AppEvent::parse("choose-folder"),
            Some(AppEvent::ChooseFolder(FolderPurpose::Open))
        ));
        assert!(matches!(
            AppEvent::parse("choose-folder:hub"),
            Some(AppEvent::ChooseFolder(FolderPurpose::Hub))
        ));
        assert!(matches!(AppEvent::parse("quit"), Some(AppEvent::Quit)));
        assert!(matches!(
            AppEvent::parse("bench-painted"),
            Some(AppEvent::BenchPainted)
        ));
        assert!(matches!(
            AppEvent::parse("bench:{\"a\":1}"),
            Some(AppEvent::BenchDone(report)) if report == "{\"a\":1}"
        ));
        assert!(matches!(
            AppEvent::parse("dictation:start"),
            Some(AppEvent::DictationStart(opts)) if opts.context.is_empty()
        ));
        assert!(matches!(
            AppEvent::parse(r#"dictation:start:{"context":["src/run.rs"]}"#),
            Some(AppEvent::DictationStart(opts)) if opts.context == ["src/run.rs"]
        ));
        assert!(matches!(
            AppEvent::parse("dictation:stop"),
            Some(AppEvent::DictationStop)
        ));
        assert!(matches!(
            AppEvent::parse("dictation:cancel"),
            Some(AppEvent::DictationCancel)
        ));
        assert!(AppEvent::parse("dictation:start:not-json").is_none());
        assert!(AppEvent::parse("nonsense").is_none());
    }

    #[test]
    fn the_window_paints_the_page_s_canvas_colour_in_each_theme() {
        // app.css declares --canvas once for the dark palette (first) and once for the light
        // one; the window paints the same colour behind the page so nothing flashes.
        let hex: Vec<(u8, u8, u8, u8)> = APP_CSS
            .lines()
            .filter_map(|line| line.trim().strip_prefix("--canvas: #"))
            .map(|value| {
                let channel = |at: usize| u8::from_str_radix(&value[at..at + 2], 16).unwrap();
                (channel(0), channel(2), channel(4), 0xff)
            })
            .collect();
        assert_eq!(hex, [canvas_color(Theme::Dark), canvas_color(Theme::Light)]);
    }

    #[test]
    fn the_page_names_each_theme_as_the_settings_file_does() {
        // ui/app.js posts `theme:${settings.theme}`, the theme as api/settings sends it.
        for theme in [
            settings::Theme::System,
            settings::Theme::Light,
            settings::Theme::Dark,
        ] {
            let name = serde_json::to_value(theme).unwrap();
            let message = format!("theme:{}", name.as_str().unwrap());
            let Some(AppEvent::SetTheme(parsed)) = AppEvent::parse(&message) else {
                panic!("{message} is not a theme message");
            };

            assert_eq!(serde_json::to_value(parsed).unwrap(), name);
        }
    }

    #[test]
    fn the_event_loop_waits_until_the_quit_deadline_and_exits_past_it() {
        assert_eq!(
            waiting(None),
            ControlFlow::Wait,
            "not quitting: wait for events"
        );

        let ahead = Instant::now() + Duration::from_secs(60);
        assert_eq!(waiting(Some(ahead)), ControlFlow::WaitUntil(ahead));

        // A deadline of now has passed: the clock `waiting` reads is at or after it.
        let now = Instant::now();
        assert_eq!(waiting(Some(now)), ControlFlow::Exit);
    }

    #[test]
    fn closing_sets_one_deadline_and_exits_at_once_without_a_request_thread() {
        let (jobs, received) = std::sync::mpsc::channel();
        let mut quit_by = None;
        let mut flow = ControlFlow::Wait;
        close_site(&jobs, &mut quit_by, &mut flow);

        let deadline = quit_by.expect("a deadline is set");
        assert_eq!(flow, ControlFlow::WaitUntil(deadline));
        assert!(deadline + Duration::from_secs(1) > Instant::now() + QUIT_WAIT);
        assert!(matches!(received.try_recv(), Ok(Job::Close)));

        // Asked again, the first deadline stands: quitting twice does not wait twice as long.
        std::thread::sleep(Duration::from_millis(5));
        close_site(&jobs, &mut quit_by, &mut flow);
        assert_eq!(quit_by, Some(deadline));
        assert_eq!(flow, ControlFlow::WaitUntil(deadline));

        // The request thread is gone: nothing will say the site closed.
        drop(received);
        close_site(&jobs, &mut quit_by, &mut flow);
        assert_eq!(flow, ControlFlow::Exit);
    }

    #[test]
    fn the_window_follows_the_system_unless_a_theme_is_chosen() {
        assert_eq!(window_theme(settings::Theme::System), None);
        assert_eq!(window_theme(settings::Theme::Light), Some(Theme::Light));
        assert_eq!(window_theme(settings::Theme::Dark), Some(Theme::Dark));
    }

    #[test]
    fn the_request_thread_answers_in_order_then_closes_the_site_before_saying_so() {
        let repo = TempRepo::new("worker-close");
        repo.write("a.txt", "a\n");

        let (site, nudges) = run_site(&repo, "ask");
        post_note(&site, "a.txt", 1, 1, "one");
        send(&site, &["N1"]);
        wait_for(&site, &nudges, "waiting");

        let (closed_sender, closed) = mpsc::channel();
        let jobs =
            spawn_site_worker(site, move || closed_sender.send(()).unwrap_or_default()).unwrap();
        let (answer_sender, answers) = mpsc::channel();
        let ask = |uri: &str, tag: &'static str| {
            let answers = answer_sender.clone();
            let request = Request::builder().uri(uri).body(Vec::new()).unwrap();
            let answer: Answer =
                Box::new(move |reply| answers.send((tag, reply.status())).unwrap());
            jobs.send(Job::Answer(request, answer)).unwrap();
        };
        ask("postil://localhost/api/repo", "first");
        ask("postil://localhost/api/notes", "second");
        jobs.send(Job::Close).unwrap();
        ask("postil://localhost/api/repo", "after");

        // Every answer now held is the request thread's: once it has answered or dropped each,
        // the channel closes.
        drop(answer_sender);

        closed
            .recv_timeout(Duration::from_secs(60))
            .expect("the request thread says it closed the site");

        // Said only once the site is gone: the live run has already ended, stopped.
        let log = fs::read_to_string(repo.root.join(".git/postil/runs/R1.jsonl")).unwrap();
        let end = log.lines().last().unwrap();
        assert!(
            end.contains("Postil closed the project while it ran"),
            "{end}"
        );

        // The request after the close is dropped unanswered: answering it could wait on a
        // main run loop that has stopped. The two requests before the close run on the worker
        // pool and may finish in either order.
        let mut answered: Vec<_> = answers.iter().collect();
        answered.sort_by_key(|(tag, _)| *tag);
        assert_eq!(
            answered,
            [("first", StatusCode::OK), ("second", StatusCode::OK)]
        );
    }

    #[test]
    fn is_slow_route_routes_heavy_work_off_the_fast_pool() {
        let req = |method: &str, uri: &str| {
            Request::builder()
                .method(method)
                .uri(uri)
                .body(Vec::new())
                .unwrap()
        };

        let slow = [
            ("GET", "postil://localhost/api/hub"),
            ("GET", "postil://localhost/api/search?q=foo"),
            ("GET", "postil://localhost/api/working-diff"),
            ("GET", "postil://localhost/api/image?path=docs/pic.png"),
            ("GET", "postil://localhost/api/pr/diff?number=1"),
            ("POST", "postil://localhost/api/pr/submit-review"),
            ("POST", "postil://localhost/api/thread/pr"),
            ("POST", "postil://localhost/api/thread/apply"),
            ("POST", "postil://localhost/api/thread/discard"),
            ("POST", "postil://localhost/api/open"),
            ("POST", "postil://localhost/api/init"),
            ("POST", "postil://localhost/api/lane/start"),
            ("POST", "postil://localhost/api/lane/resolve-conflicts"),
            ("POST", "postil://localhost/api/thread/resolve-conflicts"),
            ("POST", "postil://localhost/api/thread/take-back-merge"),
            ("POST", "postil://localhost/api/lane/gate/approve"),
            ("POST", "postil://localhost/api/lane/gate/revise"),
            ("POST", "postil://localhost/api/lane/gate/discard"),
            ("POST", "postil://localhost/api/lane/retry"),
            ("POST", "postil://localhost/api/run"),
            ("POST", "postil://localhost/api/run/review"),
            ("POST", "postil://localhost/api/hub/sync"),
            ("POST", "postil://localhost/api/hub/issues/close"),
            ("POST", "postil://localhost/api/usage/refresh"),
            ("POST", "postil://localhost/api/update/check?background=1"),
            ("POST", "postil://localhost/api/update/install"),
        ];
        for (method, uri) in slow {
            assert!(
                is_slow_route(&req(method, uri)),
                "expected slow: {method} {uri}"
            );
        }

        let fast = [
            ("GET", "postil://localhost/api/repo"),
            ("GET", "postil://localhost/api/notes"),
            ("GET", "postil://localhost/api/file?path=src/lib.rs"),
            ("GET", "postil://localhost/api/pr/draft-comments?number=1"),
            ("POST", "postil://localhost/api/pr/draft-comments"),
            ("POST", "postil://localhost/api/run/cancel"),
            ("POST", "postil://localhost/api/run/permission"),
            ("POST", "postil://localhost/api/run/question"),
            ("GET", "postil://localhost/api/hub/badge"),
        ];
        for (method, uri) in fast {
            assert!(
                !is_slow_route(&req(method, uri)),
                "expected fast: {method} {uri}"
            );
        }
    }
}
