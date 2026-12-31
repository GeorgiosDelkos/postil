//! The threads that answer the page's requests: a dispatcher that owns the site, and two pools
//! of workers, one of them for the slow routes.

use std::fmt;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use wry::http::{Method, Request, StatusCode};

use crate::error::{Error, Result};
use crate::panics;
use crate::site::{Reply, Site, reply};
use crate::sync::lock;

/// How a page worker hands an answer back: to wry's responder in the app, to a channel
/// in the tests.
pub(super) type Answer = Box<dyn FnOnce(Reply) + Send>;

/// What the dispatcher thread is asked to do ([`spawn_site_worker`]).
#[expect(
    clippy::large_enum_variant,
    reason = "a handful of jobs is queued at a time; boxing would save a few hundred bytes"
)]
pub(super) enum Job {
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
        || path.starts_with("/api/hub/pull/")
        || path == "/api/hub/issue/comments"
    {
        return true;
    }

    if method == Method::POST {
        return matches!(
            path,
            "/api/hub/sync"
                | "/api/hub/evaluate"
                | "/api/hub/issues"
                | "/api/hub/issues/close"
                | "/api/hub/publish"
                | "/api/hub/repos"
                | "/api/hub/events/read"
                | "/api/plans/turn"
                | "/api/plans/judge"
                | "/api/plans/publish"
                | "/api/open"
                | "/api/init"
                | "/api/first-commit"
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
                | "/api/lane/plan/edit"
                | "/api/lane/plan/skip-judge"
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
        );
    }

    let deletes_note = method == Method::DELETE && path == "/api/notes";

    deletes_note
        || matches!(
            path,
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
}

/// How long `Job::Close` waits for in-flight workers to finish before running `site.shutdown()`,
/// so a hung `gh` or git call on either pool never prevents live agents and `hippius-mem` from
/// being shut down cleanly within [`super::QUIT_WAIT`].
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
    let rx = Arc::new(Mutex::new(rx));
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
                    // The worker lives on: a pool has four, and none is started again.
                    drop(panics::catch(|| answer(respond(&site, &request))));
                }
            })
            .map_err(Error::SpawnWorker)?;
    }

    Ok((tx, done))
}

/// The site's answer to `request`, or the error when making it panicked.
fn respond(site: &Site, request: &Request<Vec<u8>>) -> Reply {
    let respond = || {
        #[cfg(test)]
        site.panic_if("request");

        site.respond(request)
    };
    panics::catch(respond).unwrap_or_else(|problem| {
        reply(
            StatusCode::INTERNAL_SERVER_ERROR,
            "text/plain",
            problem.into_bytes(),
        )
    })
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
pub(super) fn spawn_site_worker(
    site: Site,
    closed: impl Fn() + Send + 'static,
) -> Result<Sender<Job>> {
    const FAST_WORKERS: usize = 4;
    const SLOW_WORKERS: usize = 4;

    let site = Arc::new(site);
    let (fast_tx, fast_done) = spawn_worker_pool(&site, "page-worker", FAST_WORKERS)?;
    let (slow_tx, slow_done) = spawn_worker_pool(&site, "page-io-worker", SLOW_WORKERS)?;

    let (sender, jobs) = mpsc::channel::<Job>();
    thread::Builder::new()
        .name("page-requests".to_owned())
        .spawn(move || {
            let mut open = Some((site, fast_tx, slow_tx));
            for job in jobs {
                match job {
                    Job::Answer(request, answer) => {
                        // After a close the request is dropped unanswered: answering goes
                        // through the main run loop, which may have stopped by then.
                        if let Some((_, fast_tx, slow_tx)) = &open {
                            let tx = if is_slow_route(&request) {
                                slow_tx
                            } else {
                                fast_tx
                            };
                            drop(tx.send((request, answer)));
                        }
                    }
                    Job::StartBackground => {
                        if let Some((site, ..)) = &open {
                            drop(panics::catch(|| site.start_background_services()));
                        }
                    }
                    Job::Close => {
                        if let Some((site, fast_tx, slow_tx)) = open.take() {
                            drop(fast_tx);
                            drop(slow_tx);

                            // Bound draining of BOTH pools so a stuck worker on either cannot
                            // prevent `site.shutdown()` from terminating live agents and
                            // `hippius-mem` well within `QUIT_WAIT`.
                            let deadline = Instant::now() + WORKER_DRAIN_WAIT;
                            wait_for_workers(&fast_done, deadline);
                            wait_for_workers(&slow_done, deadline);

                            // Closed here, not by the drop: a background service may hold the
                            // site a moment longer, past the app's exit.
                            drop(panics::catch(|| site.shutdown()));
                        }

                        closed();
                    }
                }
            }
        })
        .map_err(Error::SpawnWorker)?;

    Ok(sender)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::site::tests::{TempRepo, post_note, run_site, send, wait_for};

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

    /// More requests that panic than a pool has workers: each is answered, and so is the next.
    #[test]
    fn a_request_that_panics_is_answered_and_its_worker_goes_on() {
        let repo = TempRepo::new("worker-panics");
        repo.write("a.txt", "a\n");
        let (site, _nudges) = run_site(&repo, "writes");
        post_note(&site, "a.txt", 1, 1, "one");
        let runner = site.runner_for_repo(&repo.root).unwrap();

        let (closed_sender, closed) = mpsc::channel();
        let jobs =
            spawn_site_worker(site, move || closed_sender.send(()).unwrap_or_default()).unwrap();
        let ask = |method: &str, body: &str| {
            let (sender, answer) = mpsc::channel();
            let request = Request::builder()
                .method(method)
                .uri("postil://localhost/api/run")
                .body(body.as_bytes().to_vec())
                .unwrap();
            let reply: Answer = Box::new(move |reply| sender.send(reply).unwrap());
            jobs.send(Job::Answer(request, reply)).unwrap();

            answer.recv_timeout(Duration::from_secs(60)).unwrap()
        };

        for _ in 0..6 {
            runner.panic_next("request");
            let reply = ask("POST", r#"{"notes": ["N1"]}"#);
            assert_eq!(reply.status(), StatusCode::INTERNAL_SERVER_ERROR);
            let problem = String::from_utf8_lossy(reply.body()).into_owned();
            assert!(problem.contains("a test's panic at request"), "{problem}");
        }

        let reply = ask("POST", r#"{"notes": ["N1"]}"#);
        assert_eq!(reply.status(), StatusCode::OK, "{reply:?}");

        jobs.send(Job::Close).unwrap();
        closed.recv_timeout(Duration::from_secs(60)).unwrap();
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
            ("GET", "postil://localhost/api/hub/pull/diff?number=1"),
            ("GET", "postil://localhost/api/hub/pull/image?number=1"),
            ("GET", "postil://localhost/api/hub/issue/comments?number=1"),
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
            ("POST", "postil://localhost/api/first-commit"),
            ("POST", "postil://localhost/api/lane/start"),
            ("POST", "postil://localhost/api/lane/resolve-conflicts"),
            ("POST", "postil://localhost/api/thread/resolve-conflicts"),
            ("POST", "postil://localhost/api/thread/take-back-merge"),
            ("POST", "postil://localhost/api/lane/gate/approve"),
            ("POST", "postil://localhost/api/lane/gate/revise"),
            ("POST", "postil://localhost/api/lane/gate/discard"),
            ("POST", "postil://localhost/api/lane/plan/edit"),
            ("POST", "postil://localhost/api/lane/plan/skip-judge"),
            ("POST", "postil://localhost/api/lane/retry"),
            ("POST", "postil://localhost/api/run"),
            ("POST", "postil://localhost/api/run/review"),
            ("POST", "postil://localhost/api/hub/publish"),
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
