//! On-demand background probes for live provider account quotas and rate-limit windows.
//!
//! Each probe runs on a short-lived thread; every subprocess it starts has a hard timeout,
//! and its process group is killed once its output ends or at the timeout, matching
//! `agents::Scanner` (`run_timed`). Results are cached briefly in memory so reopening the Usage
//! dialog does not spam provider endpoints, and nothing runs while the dialog is closed. Secrets
//! (OAuth tokens) are piped to `/usr/bin/curl` over stdin (`--config -`), never passed in process
//! arguments.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
#[cfg(test)]
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::acp::METHOD_NOT_FOUND;
use crate::agents;
use crate::child::{self, Keep};
use crate::sync::lock;
use crate::usage::now_secs;
use crate::usage::parse_rfc3339_secs;

mod claude;

use claude::probe_claude;

/// How long a fetched quota snapshot stays fresh before the next open re-probes it.
/// Provider windows move over hours and days, so a 5-minute cache keeps figures current
/// without spamming provider endpoints (and triggering HTTP 429 rate limits) on window focus.
const CACHE_TTL: Duration = Duration::from_secs(300);

/// How long a failed (`QuotaStatus::Error`) probe stays cached before an automatic retry.
/// Short enough to recover from a transient network hiccup, long enough not to hammer a
/// failing endpoint.
const ERROR_CACHE_TTL: Duration = Duration::from_secs(60);

/// How old a report may be for Autopilot's quota gate to act on it: three [`CACHE_TTL`]s, so
/// the page's polls keep it current while it shows, and numbers from a page hidden since are
/// not trusted.
const GATE_MAX_AGE: Duration = Duration::from_mins(15);

/// How far ahead of the clock a report's time may be and still be trusted by the gate: a step
/// back that small (an NTP correction) is not a clock gone back. Arbitrary.
const CLOCK_SKEW: Duration = Duration::from_mins(1);

/// Minimum cooldown after a provider returns HTTP 429 (rate-limited).
const RATE_LIMIT_CACHE_TTL: Duration = Duration::from_mins(5);

/// Maximum cooldown after repeated HTTP 429 responses on Claude OAuth/usage endpoints.
const RATE_LIMIT_MAX_BACKOFF: Duration = Duration::from_mins(15);

/// Hard limit on one subprocess a probe runs (`security`, `curl`, `codex app-server`,
/// `agy -p /usage`, or `grok agent stdio`). Most probes run one; Claude's usually two (the
/// Keychain read, then the usage request), and more when its token needs a refresh (see
/// [`LOADING_TIMEOUT`]). Arbitrary: long enough for `agy` to start its local language server
/// when cold, short enough that the dialog does not show "Loading" for long.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Hard limit on automatic `grok update` self-heal when an older Grok CLI lacks quota support.
const GROK_UPDATE_TIMEOUT: Duration = Duration::from_secs(60);

/// Cooldown between automatic `grok update` attempts so a broken network or still-unsupported
/// CLI never triggers repeated update loops.
const GROK_UPDATE_COOLDOWN: Duration = Duration::from_hours(6);

/// How long an in-flight `Loading` entry stays fresh before a later poll replaces its probe.
/// Covers Claude's Keychain + OAuth refresh + usage fetch, as well as a one-time `grok update`
/// self-heal followed by a re-probe.
const LOADING_TIMEOUT: Duration =
    Duration::from_secs(GROK_UPDATE_TIMEOUT.as_secs() + PROBE_TIMEOUT.as_secs() + 10);

/// State of a live quota probe for one agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum QuotaStatus {
    Loading,
    Ok,
    Unavailable,
    Error,
}

/// One rolling or per-model quota window reported by a provider.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuotaWindow {
    pub(crate) label: String,
    /// Compact label (`"5h"`, `"wk"`, `"1d"`, `"mo"`) for primary account windows shown in the
    /// inline sidebar strip and agent picker; `None` on secondary per-model buckets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) short_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) model: Option<String>,
    /// Percentage of the window consumed, clamped to `0.0..=100.0`.
    pub(crate) used_percent: f64,
    /// Unix epoch seconds when this window resets, when reported.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) resets_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) detail: Option<String>,
}

/// Extra spend or credit balance reported alongside quota windows.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreditInfo {
    pub(crate) label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) used: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) limit: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) remaining: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) currency: Option<String>,
    pub(crate) unlimited: bool,
}

/// Normalized live quota report for one agent.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuotaReport {
    pub(crate) status: QuotaStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) plan: Option<String>,
    pub(crate) windows: Vec<QuotaWindow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) credits: Option<CreditInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) fetched_at: Option<u64>,
    /// Minimum cooldown before an automatic cached re-probe, used to back off after HTTP 429.
    #[serde(skip)]
    pub(crate) retry_after: Option<Duration>,
}

impl QuotaReport {
    pub(crate) fn loading() -> Self {
        Self {
            status: QuotaStatus::Loading,
            plan: None,
            windows: Vec::new(),
            credits: None,
            message: None,
            fetched_at: None,
            retry_after: None,
        }
    }

    /// A reading taken now: the account's plan, its windows and its credits.
    fn ok(plan: Option<String>, windows: Vec<QuotaWindow>, credits: Option<CreditInfo>) -> Self {
        Self {
            status: QuotaStatus::Ok,
            plan,
            windows,
            credits,
            message: None,
            fetched_at: Some(now_secs()),
            retry_after: None,
        }
    }

    /// A `Loading` report that carries forward the last successful snapshot's windows, credits,
    /// plan, and timestamp so agents stay visible in the UI while a background refresh runs.
    fn loading_with_cached(last_ok: Option<&Self>) -> Self {
        let Some(ok) = last_ok else {
            return Self::loading();
        };
        Self {
            status: QuotaStatus::Loading,
            plan: ok.plan.clone(),
            windows: ok.windows.clone(),
            credits: ok.credits.clone(),
            message: None,
            fetched_at: ok.fetched_at,
            retry_after: None,
        }
    }

    pub(crate) fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: QuotaStatus::Unavailable,
            plan: None,
            windows: Vec::new(),
            credits: None,
            message: Some(message.into()),
            fetched_at: Some(now_secs()),
            retry_after: None,
        }
    }

    pub(crate) fn error(message: impl Into<String>) -> Self {
        Self {
            status: QuotaStatus::Error,
            plan: None,
            windows: Vec::new(),
            credits: None,
            message: Some(message.into()),
            fetched_at: Some(now_secs()),
            retry_after: None,
        }
    }

    pub(crate) fn rate_limited(message: impl Into<String>, retry_after: Duration) -> Self {
        Self {
            retry_after: Some(retry_after),
            ..Self::error(message)
        }
    }
}

/// Function that probes one built-in agent's live provider quota.
type ProbeFn = Arc<dyn Fn(&str, &OsStr) -> QuotaReport + Send + Sync>;

/// Which cached quota reports [`QuotaPoller::query`] serves and which it probes again.
#[derive(Debug, Clone, Copy)]
pub(crate) enum QuotaFetch {
    /// Serve cached reports; probe only an entry that is missing, older than
    /// [`CACHE_TTL`] (or [`ERROR_CACHE_TTL`] / `retry_after` for failed probes), or in flight
    /// past [`LOADING_TIMEOUT`]. `GET /api/usage`.
    Cached,
    /// Probe every finished entry again, but keep a probe still in flight within
    /// [`LOADING_TIMEOUT`]: its result is the fresh one. `POST /api/usage/refresh`.
    Refresh,
}

/// Manages cached and in-flight provider quota probes across requests.
///
/// # Invariants
///
/// Each cache entry names the id of the latest probe started for it, and only that probe may
/// store its result. Ids are never reused, so a slow probe that a newer one replaced (after
/// [`LOADING_TIMEOUT`], or a Refresh of a finished entry) cannot overwrite the newer result,
/// whichever finishes last.
pub(crate) struct QuotaPoller {
    probe: ProbeFn,
    state: Arc<Mutex<PollerState>>,
    /// How long a cached `Ok`/`Unavailable` report stays fresh. Always [`CACHE_TTL`] outside tests.
    cache_ttl: Duration,
    /// How long a cached `Error` report stays fresh. Always [`ERROR_CACHE_TTL`] outside tests.
    error_cache_ttl: Duration,
    /// How long a probe may stay in flight before the next poll replaces it. Always
    /// [`LOADING_TIMEOUT`] outside tests.
    loading_timeout: Duration,
    /// Every probe thread started, so a test can wait for the probes it started.
    #[cfg(test)]
    threads: Mutex<Vec<JoinHandle<()>>>,
}

#[derive(Default)]
struct PollerState {
    /// The id the next probe gets.
    next_probe: u64,
    entries: HashMap<String, CachedQuota>,
}

struct CachedQuota {
    report: QuotaReport,
    /// Most recent successful (`QuotaStatus::Ok`) report for this agent, preserved across
    /// background refreshes (`Loading`) and transient failures (`Error`).
    last_ok: Option<QuotaReport>,
    updated: Instant,
    /// Id of the latest probe started for this entry.
    probe: u64,
}

impl QuotaPoller {
    /// A poller using the real provider probes. Starts no background work until asked.
    pub(crate) fn live() -> Self {
        Self::new(probe_agent)
    }

    /// A poller whose probes call `probe`, used by tests without network or CLIs.
    pub(crate) fn new(probe: impl Fn(&str, &OsStr) -> QuotaReport + Send + Sync + 'static) -> Self {
        Self {
            probe: Arc::new(probe),
            state: Arc::new(Mutex::new(PollerState::default())),
            cache_ttl: CACHE_TTL,
            error_cache_ttl: ERROR_CACHE_TTL,
            loading_timeout: LOADING_TIMEOUT,
            #[cfg(test)]
            threads: Mutex::new(Vec::new()),
        }
    }

    /// Returns the highest primary-window usage percentage currently cached for any of `names`,
    /// without starting network probes. Used by Autopilot's quota gate before launching runs.
    ///
    /// Only what still holds counts: a window whose `resets_at` has passed is skipped, and so is
    /// a report fetched more than [`GATE_MAX_AGE`] ago. Probes run while the page polls, and a
    /// hidden page does not: old numbers would hold Autopilot back after the window reset, or
    /// let it run past a limit reached since.
    pub(crate) fn cached_max_used_percent(&self, names: &[&str]) -> Option<(String, f64)> {
        self.max_used_percent_at(names, now_secs())
    }

    /// [`Self::cached_max_used_percent`] as of `now`, in seconds since the Unix epoch.
    fn max_used_percent_at(&self, names: &[&str], now: u64) -> Option<(String, f64)> {
        let state = lock(&self.state);
        let mut worst: Option<(String, f64)> = None;
        for &name in names {
            let Some(entry) = state.entries.get(name) else {
                continue;
            };
            let report = if entry.report.status == QuotaStatus::Ok {
                Some(&entry.report)
            } else {
                entry.last_ok.as_ref()
            };
            let Some(report) = report.filter(|report| {
                // One fetched "later" than now was read before the clock went back: how old it is
                // is unknown, so it is not trusted, past a minute's skew.
                report.fetched_at.is_some_and(|at| {
                    at <= now.saturating_add(CLOCK_SKEW.as_secs())
                        && now.saturating_sub(at) <= GATE_MAX_AGE.as_secs()
                })
            }) else {
                continue;
            };
            let has_primary = report.windows.iter().any(|w| w.short_label.is_some());
            for window in &report.windows {
                if (has_primary && window.short_label.is_none())
                    || window.resets_at.is_some_and(|at| at <= now)
                {
                    continue;
                }
                if worst
                    .as_ref()
                    .is_none_or(|(_, pct)| window.used_percent > *pct)
                {
                    worst = Some((name.to_owned(), window.used_percent));
                }
            }
        }
        worst
    }

    /// Returns the latest quota report for each named agent, and starts background probes
    /// for the entries `fetch` asks to probe again (see [`QuotaFetch`]). Does not wait for
    /// a probe: a probe in flight reports [`QuotaStatus::Loading`].
    pub(crate) fn query(
        &self,
        names: &[&str],
        search_path: &OsStr,
        fetch: QuotaFetch,
    ) -> HashMap<String, QuotaReport> {
        let mut to_spawn: Vec<(String, u64)> = Vec::new();
        let mut results = HashMap::with_capacity(names.len());
        {
            let mut state = lock(&self.state);
            for &name in names {
                let keep = state.entries.get(name).is_some_and(|entry| {
                    let age = entry.updated.elapsed();
                    match entry.report.status {
                        QuotaStatus::Loading => age < self.loading_timeout,
                        QuotaStatus::Ok | QuotaStatus::Unavailable => {
                            matches!(fetch, QuotaFetch::Cached) && age < self.cache_ttl
                        }
                        QuotaStatus::Error => {
                            let ttl = entry
                                .report
                                .retry_after
                                .map_or(self.error_cache_ttl, |wait| {
                                    wait.max(self.error_cache_ttl)
                                });
                            matches!(fetch, QuotaFetch::Cached) && age < ttl
                        }
                    }
                });
                if keep {
                    results.insert(name.to_owned(), state.entries[name].report.clone());
                    continue;
                }

                let prev_last_ok = state
                    .entries
                    .get(name)
                    .and_then(|entry| entry.last_ok.clone());
                let probe = state.next_probe;
                state.next_probe += 1;
                let loading = QuotaReport::loading_with_cached(prev_last_ok.as_ref());
                state.entries.insert(
                    name.to_owned(),
                    CachedQuota {
                        report: loading.clone(),
                        last_ok: prev_last_ok,
                        updated: Instant::now(),
                        probe,
                    },
                );
                results.insert(name.to_owned(), loading);
                to_spawn.push((name.to_owned(), probe));
            }
        }

        for (name, probe) in to_spawn {
            self.spawn_probe(&name, probe, search_path);
        }
        results
    }

    /// Starts probe number `probe` for agent `name` on its own thread.
    fn spawn_probe(&self, name: &str, probe: u64, search_path: &OsStr) {
        let probe_fn = Arc::clone(&self.probe);
        let shared = Arc::clone(&self.state);
        let path = search_path.to_owned();
        let agent_name = name.to_owned();
        let spawned = std::thread::Builder::new()
            .name(format!("quota-{name}"))
            .spawn(move || {
                let report = probe_fn(&agent_name, &path);
                store(&shared, &agent_name, probe, report);
            });
        match spawned {
            Ok(handle) => {
                #[cfg(test)]
                lock(&self.threads).push(handle);
                // Outside tests nothing waits for a probe: it reports through `store`.
                #[cfg(not(test))]
                drop(handle);
            }
            Err(error) => store(
                &self.state,
                name,
                probe,
                QuotaReport::error(format!("cannot start a quota check thread: {error}")),
            ),
        }
    }

    /// Replaces how long a probe may stay in flight, so a test can start a second probe for
    /// an entry while the first still runs.
    #[cfg(test)]
    fn with_loading_timeout(mut self, timeout: Duration) -> Self {
        self.loading_timeout = timeout;
        self
    }

    /// Replaces cache TTLs so tests can exercise expiry without sleeping.
    #[cfg(test)]
    fn with_cache_ttls(mut self, cache_ttl: Duration, error_cache_ttl: Duration) -> Self {
        self.cache_ttl = cache_ttl;
        self.error_cache_ttl = error_cache_ttl;
        self
    }

    /// Takes the handles of every probe thread started so far, in start order.
    #[cfg(test)]
    fn take_probes(&self) -> Vec<JoinHandle<()>> {
        std::mem::take(&mut *lock(&self.threads))
    }

    /// Waits until every probe thread started so far has stored or dropped its result.
    #[cfg(test)]
    pub(crate) fn join_probes(&self) {
        for handle in self.take_probes() {
            handle.join().expect("a quota probe thread panicked");
        }
    }
}

impl fmt::Debug for QuotaPoller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = lock(&self.state);
        f.debug_struct("QuotaPoller")
            .field("probes_started", &state.next_probe)
            .field("cached", &state.entries.len())
            .finish_non_exhaustive()
    }
}

/// Stores `report` as agent `name`'s result when probe number `probe` is still the latest
/// probe for that entry, and drops it otherwise.
fn store(state: &Mutex<PollerState>, name: &str, probe: u64, report: QuotaReport) {
    let mut state = lock(state);
    if let Some(entry) = state.entries.get_mut(name)
        && entry.probe == probe
    {
        match report.status {
            QuotaStatus::Ok => {
                entry.last_ok = Some(report.clone());
                entry.report = report;
            }
            QuotaStatus::Error => {
                if let Some(ok) = &entry.last_ok {
                    entry.report = QuotaReport {
                        status: QuotaStatus::Error,
                        plan: ok.plan.clone(),
                        windows: ok.windows.clone(),
                        credits: ok.credits.clone(),
                        message: report.message,
                        fetched_at: ok.fetched_at,
                        retry_after: report.retry_after,
                    };
                } else {
                    entry.report = report;
                }
            }
            QuotaStatus::Unavailable => {
                entry.last_ok = None;
                entry.report = report;
            }
            QuotaStatus::Loading => {
                entry.report = report;
            }
        }
        entry.updated = Instant::now();
    }
}

/// Dispatches a live quota probe for a built-in agent name.
fn probe_agent(name: &str, search_path: &OsStr) -> QuotaReport {
    match name {
        "Claude" => probe_claude(),
        "Codex" => probe_codex(search_path),
        "Antigravity" => probe_antigravity(search_path),
        "Grok" => probe_grok(search_path),
        "OpenCode" => QuotaReport::unavailable(
            "OpenCode routes across multiple providers — see activity below",
        ),
        _ => QuotaReport::unavailable("No provider quota source"),
    }
}

/// Longest JSON-RPC line read from a quota probe's stdout, newline included; longer lines are
/// skipped so a noisy or misbehaving CLI cannot grow memory without bound. Smaller in tests so
/// oversized-line handling runs cheaply.
const MAX_PROBE_LINE_BYTES: usize = if cfg!(test) { 16 << 10 } else { 1 << 20 };

fn probe_codex(search_path: &OsStr) -> QuotaReport {
    let Some(program) = agents::find_program("codex", search_path) else {
        return QuotaReport::unavailable("Codex CLI not found on PATH");
    };
    let mut child = match Command::new(&program)
        .arg("app-server")
        .env("PATH", search_path)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            return QuotaReport::error(format!("could not start codex app-server: {error}"));
        }
    };

    let requests = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","#,
        r#""params":{"clientInfo":{"name":"postil","version":""#,
        env!("CARGO_PKG_VERSION"),
        r#""}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"account/read","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"account/rateLimits/read","params":{}}"#,
        "\n",
    );
    let result = query_stdio_server(&mut child, "codex app-server", requests, |_, stdout| {
        collect_codex_replies(stdout)
    });
    drop(child::end(&mut child));

    match result {
        Ok((account, limits)) => parse_codex_quota(account.as_ref(), limits.as_ref()),
        Err(message) => QuotaReport::error(message),
    }
}

/// Sends `requests` to a running JSON-RPC stdio server and collects its replies within
/// [`PROBE_TIMEOUT`]. `collect` gets the child's stdin too, to send a request that must wait
/// for an earlier reply; stdin stays open until `collect` returns. Does not stop the child.
fn query_stdio_server<T: Send + 'static>(
    child: &mut Child,
    server_name: &'static str,
    requests: &str,
    collect: impl FnOnce(&mut ChildStdin, ChildStdout) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let mut stdin = child
        .stdin
        .take()
        .expect("stdio quota probe starts child with piped stdin");
    let stdout = child
        .stdout
        .take()
        .expect("stdio quota probe starts child with piped stdout");
    send_requests(&mut stdin, server_name, requests)?;

    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("quota-stdio-read".to_owned())
        .spawn(move || drop(sender.send(collect(&mut stdin, stdout))))
        .map_err(|error| format!("cannot start a thread to read {server_name}: {error}"))?;
    receiver.recv_timeout(PROBE_TIMEOUT).map_err(|_| {
        format!(
            "{server_name} did not answer within {} s",
            PROBE_TIMEOUT.as_secs()
        )
    })?
}

/// Writes `requests` to a stdio server. Ignores `BrokenPipe`, so a child that exits at once
/// still has its stdout read to the end, and its replies, if any, are judged there.
fn send_requests(stdin: &mut ChildStdin, server_name: &str, requests: &str) -> Result<(), String> {
    match stdin
        .write_all(requests.as_bytes())
        .and_then(|()| stdin.flush())
    {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => {
            Err(format!("cannot write to {server_name}: {error}"))
        }
        _ => Ok(()),
    }
}

/// Reads bounded JSON-RPC response lines (ignoring notifications and server-initiated requests
/// carrying `"method"`) until `on_reply` returns `Ok(true)`, an error, or EOF.
fn read_jsonrpc_replies(
    stdout: impl Read,
    mut on_reply: impl FnMut(u64, Value) -> Result<bool, String>,
) -> Result<(), String> {
    let mut reader = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        match (&mut reader)
            .take(MAX_PROBE_LINE_BYTES as u64)
            .read_until(b'\n', &mut line)
        {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if line.len() == MAX_PROBE_LINE_BYTES && line.last() != Some(&b'\n') {
            if reader.skip_until(b'\n').is_err() {
                break;
            }
            continue;
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            continue;
        };
        let Ok(msg) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        if msg.get("method").is_some() {
            continue;
        }
        let Some(id) = msg.get("id").and_then(Value::as_u64) else {
            continue;
        };
        if on_reply(id, msg)? {
            break;
        }
    }
    Ok(())
}

/// Extracts an `initialize` error message when `"error"` is present and non-null.
fn rpc_init_error(msg: &Value, server_name: &str) -> Option<String> {
    let err = msg.get("error").filter(|v| !v.is_null())?;
    Some(
        err.get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(
                || format!("{server_name} refused initialize"),
                bounded_provider_text,
            ),
    )
}

/// Reads `codex app-server` replies until both the account and the rate-limit reply arrived,
/// the output ends, or `initialize` failed.
fn collect_codex_replies(stdout: ChildStdout) -> Result<(Option<Value>, Option<Value>), String> {
    let mut account = None;
    let mut limits = None;
    read_jsonrpc_replies(stdout, |id, msg| {
        match id {
            1 => {
                if let Some(err) = rpc_init_error(&msg, "codex app-server") {
                    return Err(err);
                }
            }
            2 => account = Some(msg),
            3 => limits = Some(msg),
            _ => {}
        }
        Ok(account.is_some() && limits.is_some())
    })?;
    Ok((account, limits))
}

fn parse_codex_quota(account: Option<&Value>, limits: Option<&Value>) -> QuotaReport {
    let auth_mode = account
        .and_then(|msg| msg.get("result"))
        .and_then(|res| {
            res.get("authMode")
                .or_else(|| res.get("account").and_then(|acc| acc.get("type")))
        })
        .and_then(Value::as_str);
    let plan = account
        .and_then(|msg| msg.get("result"))
        .and_then(|res| {
            res.get("planType")
                .or_else(|| res.get("account").and_then(|acc| acc.get("planType")))
        })
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(title_case);

    if matches!(auth_mode, Some("apikey" | "apiKey" | "api_key")) {
        return QuotaReport::unavailable("API key mode — no subscription quota window");
    }

    // An account read that names no account: signed out, so there is no quota to read.
    let account_result = account.and_then(|msg| msg.get("result"));
    if account_result
        .and_then(|res| res.get("account"))
        .is_some_and(Value::is_null)
    {
        return QuotaReport::unavailable("Not signed in — run `codex login` in a terminal");
    }

    // Signed in (the account read said so) but no limits: a failed call, as when offline, not
    // a missing quota source, so the last good numbers stay and the probe is retried soon.
    let Some(limits_msg) = limits else {
        return QuotaReport::error("Codex did not return rate limit data");
    };
    if let Some(error) = limits_msg.get("error").filter(|error| !error.is_null()) {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Codex could not read its rate limits");
        return QuotaReport::error(bounded_provider_text(message));
    }
    let Some(result) = limits_msg.get("result") else {
        return QuotaReport::error("Codex did not return rate limit data");
    };

    let mut windows = Vec::new();
    let mut credits = None;

    if let Some(primary_bucket) = result.get("rateLimits").filter(|v| v.is_object()) {
        collect_codex_bucket(primary_bucket, None, &mut windows);
        credits = parse_codex_credits(primary_bucket);
    }
    if let Some(by_id) = result.get("rateLimitsByLimitId").and_then(Value::as_object) {
        for (limit_id, bucket) in by_id {
            if limit_id == "codex" && !windows.is_empty() {
                continue;
            }
            let model_name = bucket
                .get("limitName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(limit_id.as_str());
            collect_codex_bucket(bucket, Some(model_name), &mut windows);
            if credits.is_none() {
                credits = parse_codex_credits(bucket);
            }
        }
    }

    // Signed in (the account read named one), with no window to read: not a sign-out.
    if windows.is_empty() && credits.is_none() {
        return QuotaReport::unavailable("Codex reported no active quota windows");
    }
    QuotaReport::ok(plan, windows, credits)
}

fn collect_codex_bucket(bucket: &Value, model: Option<&str>, out: &mut Vec<QuotaWindow>) {
    let slots = [
        ("primary", "5-hour window", "5h"),
        ("secondary", "7-day window", "wk"),
    ];
    for (field, fallback_label, fallback_short) in slots {
        let Some(win) = bucket.get(field).filter(|v| v.is_object()) else {
            continue;
        };
        let Some(used) = win
            .get("usedPercent")
            .or_else(|| win.get("used_percent"))
            .and_then(Value::as_f64)
        else {
            continue;
        };
        let resets_at = win
            .get("resetsAt")
            .or_else(|| win.get("resets_at"))
            .and_then(Value::as_u64);
        let mins = win
            .get("windowDurationMins")
            .or_else(|| win.get("window_minutes"))
            .and_then(Value::as_u64);
        let (window_name, short_code) = match mins {
            Some(m) if (60 * 24 * 6..=60 * 24 * 8).contains(&m) => {
                (format!("{}-day window", m / (60 * 24)), "wk".to_owned())
            }
            Some(m) if m >= 60 * 24 => {
                let days = m / (60 * 24);
                (format!("{days}-day window"), format!("{days}d"))
            }
            Some(m) if m >= 60 => {
                let hours = m / 60;
                (format!("{hours}-hour window"), format!("{hours}h"))
            }
            Some(m) if m > 0 => (format!("{m}-min window"), format!("{m}m")),
            _ => (fallback_label.to_owned(), fallback_short.to_owned()),
        };
        let label = match model {
            Some(name) => format!("{name} ({window_name})"),
            None => window_name,
        };
        out.push(QuotaWindow {
            label,
            short_label: model.is_none().then_some(short_code),
            model: model.map(str::to_owned),
            used_percent: clamp_percent(used),
            resets_at,
            detail: None,
        });
    }
}

fn parse_codex_credits(bucket: &Value) -> Option<CreditInfo> {
    let credits = bucket.get("credits").filter(|v| v.is_object())?;
    let has_credits = credits
        .get("hasCredits")
        .or_else(|| credits.get("has_credits"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let unlimited = credits
        .get("unlimited")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !has_credits && !unlimited {
        return None;
    }
    let balance = credits.get("balance").and_then(|val| {
        val.as_f64()
            .or_else(|| val.as_str().and_then(|s| s.parse::<f64>().ok()))
    });
    Some(CreditInfo {
        label: "Credits".to_owned(),
        used: None,
        limit: None,
        remaining: balance,
        currency: None,
        unlimited,
    })
}

fn probe_antigravity(search_path: &OsStr) -> QuotaReport {
    let Some(program) = agents::find_program("agy", search_path) else {
        return QuotaReport::unavailable("Antigravity CLI (`agy`) not found on PATH");
    };
    let cwd = std::env::temp_dir().join("postil-quota");
    if let Err(error) = fs::create_dir_all(&cwd) {
        return QuotaReport::error(format!("cannot make the folder {}: {error}", cwd.display()));
    }
    let output = match run_timed(
        Command::new(&program)
            .args([
                "-p",
                "/usage",
                "--output-format",
                "json",
                "--print-timeout",
                "12s",
            ])
            .current_dir(&cwd)
            .env("PATH", search_path),
        None,
        PROBE_TIMEOUT,
    ) {
        Ok(output) => output,
        Err(message) => return QuotaReport::error(message),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    parse_antigravity_quota(&stdout, output.status.success())
}

fn parse_antigravity_quota(stdout: &str, exit_ok: bool) -> QuotaReport {
    let Some(json) = extract_antigravity_json(stdout) else {
        // A failed run with no answer is signed out only when its words say so: a crash or a
        // dropped connection keeps the last good numbers (docs/design.md, "Usage").
        return if !exit_ok && says_signed_out(stdout) {
            QuotaReport::unavailable("Not signed in — run `agy login` in a terminal")
        } else if exit_ok {
            QuotaReport::error("unreadable reply from agy /usage")
        } else {
            QuotaReport::error("agy /usage failed without an answer")
        };
    };

    if let Some(report) = antigravity_error_report(&json) {
        return report;
    }

    let groups = json
        .get("command")
        .and_then(|cmd| cmd.get("data"))
        .or_else(|| json.get("data"))
        .and_then(|data| data.get("groups"))
        .and_then(Value::as_array);
    let mut windows = Vec::new();
    if let Some(groups) = groups {
        let has_gemini = groups.iter().any(|group| {
            group
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.eq_ignore_ascii_case("Gemini Models"))
        });
        for (idx, group) in groups.iter().enumerate() {
            let name = group.get("name").and_then(Value::as_str).unwrap_or("");
            let is_primary =
                name.eq_ignore_ascii_case("Gemini Models") || (!has_gemini && idx == 0);
            collect_antigravity_group(group, is_primary, &mut windows);
        }
    }

    if windows.is_empty() {
        let message = if exit_ok {
            "Antigravity reported no active quota windows"
        } else {
            "Not signed in — run `agy login` in a terminal"
        };
        return QuotaReport::unavailable(message);
    }
    QuotaReport::ok(None, windows, None)
}

fn extract_antigravity_json(stdout: &str) -> Option<Value> {
    let trimmed = stdout.trim();
    if let Ok(val) = serde_json::from_str::<Value>(trimmed)
        && val.is_object()
    {
        return Some(val);
    }
    // Handle JSONL streams or trailing warning lines by scanning from the last object line.
    if let Some(val) = trimmed
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .find(|val| {
            val.is_object()
                && ["command", "status", "error", "data"]
                    .iter()
                    .any(|key| val.get(*key).is_some())
        })
    {
        return Some(val);
    }
    // Fallback for multi-line pretty JSON preceded by startup banner lines.
    trimmed
        .rmatch_indices("\n{")
        .find_map(|(idx, _)| serde_json::from_str::<Value>(&trimmed[idx + 1..]).ok())
        .filter(Value::is_object)
}

fn antigravity_error_report(json: &Value) -> Option<QuotaReport> {
    let status = json.get("status").and_then(Value::as_str);
    let failed_status = status.is_some_and(|s| !s.eq_ignore_ascii_case("SUCCESS"));
    let err_val = json
        .get("error")
        .or_else(|| json.get("command").and_then(|c| c.get("error")))
        .filter(|v| !v.is_null());
    if !failed_status && err_val.is_none() {
        return None;
    }
    let message = err_val
        .and_then(|err| {
            err.as_str()
                .or_else(|| err.get("message").and_then(Value::as_str))
        })
        .or_else(|| json.get("message").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // A failure that says nothing: a failed call, which keeps the last good numbers.
    let Some(msg) = message else {
        return Some(QuotaReport::error("agy /usage failed without saying why"));
    };
    // `says_signed_out`, not any "auth": "OAuth server unavailable" is a failed call.
    let bounded = bounded_provider_text(msg);
    Some(if says_signed_out(msg) {
        QuotaReport::unavailable(bounded)
    } else {
        QuotaReport::error(bounded)
    })
}

fn collect_antigravity_group(group: &Value, is_primary: bool, out: &mut Vec<QuotaWindow>) {
    let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
        return;
    };
    let raw_group = group
        .get("name")
        .and_then(Value::as_str)
        .map_or("", str::trim);
    let (prefix, model) = if raw_group.is_empty() || raw_group.eq_ignore_ascii_case("Gemini Models")
    {
        ("Gemini models".to_owned(), None)
    } else if raw_group.eq_ignore_ascii_case("Claude and GPT models") {
        ("Claude & GPT".to_owned(), Some("claude-gpt".to_owned()))
    } else {
        let name = bounded_provider_text(raw_group);
        (name.clone(), Some(name))
    };

    let mut group_windows: Vec<(u8, QuotaWindow)> = Vec::new();
    for bucket in buckets {
        let used = ["remaining_fraction", "remainingFraction"]
            .into_iter()
            .find_map(|key| bucket.get(key).and_then(Value::as_f64))
            .filter(|val| val.is_finite())
            .map(|rem| (1.0 - rem) * 100.0)
            .or_else(|| {
                ["used_percent", "usedPercent"]
                    .into_iter()
                    .find_map(|key| bucket.get(key).and_then(Value::as_f64))
                    .filter(|val| val.is_finite())
            });
        let Some(used) = used else {
            continue;
        };
        let (suffix, short, rank) = antigravity_window_labels(
            bucket.get("window").and_then(Value::as_str),
            bucket.get("name").and_then(Value::as_str),
        );
        // Unused buckets report `"1970-01-01T00:00:00Z"` (epoch 0), which means no timer has
        // started yet rather than an imminent reset.
        let resets_at = ["reset_time", "resetTime", "resets_at", "resetsAt"]
            .into_iter()
            .find_map(|key| bucket.get(key).and_then(Value::as_str))
            .and_then(parse_rfc3339_secs)
            .filter(|&ts| ts > 0);
        group_windows.push((
            rank,
            QuotaWindow {
                label: format!("{prefix} ({suffix})"),
                short_label: is_primary.then_some(short).flatten().map(str::to_owned),
                model: model.clone(),
                used_percent: clamp_percent(used),
                resets_at,
                detail: None,
            },
        ));
    }
    group_windows.sort_by_key(|(rank, _)| *rank);
    out.extend(group_windows.into_iter().map(|(_, win)| win));
}

fn antigravity_window_labels(
    window: Option<&str>,
    name: Option<&str>,
) -> (String, Option<&'static str>, u8) {
    match window.map(str::trim) {
        Some("5h") => ("5h".to_owned(), Some("5h"), 0),
        Some("daily" | "1d" | "24h") => ("24h".to_owned(), Some("1d"), 1),
        Some("weekly") => ("weekly".to_owned(), Some("wk"), 2),
        Some("monthly") => ("monthly".to_owned(), Some("mo"), 3),
        other => {
            let fallback = other
                .filter(|s| !s.is_empty())
                .or_else(|| name.map(str::trim).filter(|s| !s.is_empty()))
                .unwrap_or("quota");
            (bounded_provider_text(fallback), None, 4)
        }
    }
}

fn grok_update_gate() -> &'static Mutex<Option<Instant>> {
    static LAST_ATTEMPT: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    LAST_ATTEMPT.get_or_init(|| Mutex::new(None))
}

fn probe_grok(search_path: &OsStr) -> QuotaReport {
    probe_grok_with_gate(search_path, grok_update_gate())
}

fn probe_grok_with_gate(search_path: &OsStr, update_gate: &Mutex<Option<Instant>>) -> QuotaReport {
    let Some(program) = agents::find_program("grok", search_path) else {
        return QuotaReport::unavailable("Grok CLI not found on PATH");
    };
    let cwd = std::env::temp_dir().join("postil-quota");
    if let Err(error) = fs::create_dir_all(&cwd) {
        return QuotaReport::error(format!("cannot make the folder {}: {error}", cwd.display()));
    }
    let has_api_key = std::env::var_os("XAI_API_KEY").is_some_and(|val| !val.is_empty());

    // Grok 2.x exposes a direct `grok usage --json` subcommand; prefer it before legacy stdio.
    if let Some(report) = probe_grok_usage_cli(&program, &cwd, search_path, has_api_key) {
        return report;
    }

    let first = probe_grok_stdio(&program, &cwd, search_path, has_api_key);
    if !grok_needs_update(&first) {
        return first;
    }

    // Legacy Grok CLI that supports neither `grok usage --json` nor `_x.ai/billing`: attempt an
    // automatic `grok update` at most once per cooldown, then immediately re-probe.
    if !try_auto_update_grok(&program, &cwd, search_path, update_gate) {
        return first;
    }
    let refreshed_program = agents::find_program("grok", search_path).unwrap_or(program);
    if let Some(report) = probe_grok_usage_cli(&refreshed_program, &cwd, search_path, has_api_key) {
        return report;
    }
    probe_grok_stdio(&refreshed_program, &cwd, search_path, has_api_key)
}

fn grok_needs_update(report: &QuotaReport) -> bool {
    report.status == QuotaStatus::Unavailable
        && report
            .message
            .as_deref()
            .is_some_and(|msg| msg.contains("grok update"))
}

/// Runs `grok update` once per [`GROK_UPDATE_COOLDOWN`] under `update_gate` (and a cross-process
/// lock file so multiple Postil windows never overwrite the CLI binary simultaneously). Releases
/// `update_gate` before spawning the subprocess so concurrent probes are never blocked for 60s.
fn try_auto_update_grok(
    program: &Path,
    cwd: &Path,
    search_path: &OsStr,
    update_gate: &Mutex<Option<Instant>>,
) -> bool {
    {
        let mut last = lock(update_gate);
        if last.is_some_and(|when| when.elapsed() < GROK_UPDATE_COOLDOWN) {
            return false;
        }
        *last = Some(Instant::now());
    }
    let Ok(_file_lock) = crate::files::lock(&cwd.join("grok-update.lock")) else {
        return false;
    };
    let output = run_timed(
        Command::new(program)
            .arg("update")
            .current_dir(cwd)
            .env("PATH", search_path),
        None,
        GROK_UPDATE_TIMEOUT,
    );
    matches!(output, Ok(out) if out.status.success())
}

/// Probes Grok 2.x's `grok usage --json` subcommand. Returns `None` when the CLI does not
/// recognize `usage --json` or does not emit a usage JSON object, so callers fall back to legacy
/// `grok agent stdio`. Parses JSON stdout even on non-zero exit (e.g., signed-out Grok 2.x) so
/// auth failures never trigger a spurious `grok update`.
fn probe_grok_usage_cli(
    program: &Path,
    cwd: &Path,
    search_path: &OsStr,
    has_api_key: bool,
) -> Option<QuotaReport> {
    let output = run_timed(
        Command::new(program)
            .args(["usage", "--json"])
            .current_dir(cwd)
            .env("PATH", search_path),
        None,
        PROBE_TIMEOUT,
    )
    .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed: Value = serde_json::from_str(trimmed).ok()?;
    parse_grok_usage_cli(&parsed, has_api_key)
}

/// Parses the JSON object returned by `grok usage --json` (Grok 2.x). Returns `None` for
/// non-matching JSON (such as JSON-RPC lines from older shims).
fn parse_grok_usage_cli(value: &Value, has_api_key: bool) -> Option<QuotaReport> {
    let obj = value.as_object()?;
    if obj.contains_key("jsonrpc") {
        return None;
    }
    let status = obj.get("status").and_then(Value::as_str);
    let used = ["usedPercent", "used_percent"]
        .into_iter()
        .find_map(|key| obj.get(key).and_then(Value::as_f64));
    if status.is_none() && used.is_none() && !obj.contains_key("plan") {
        return None;
    }

    if let Some(st) = status
        && !st.eq_ignore_ascii_case("ok")
        && used.is_none()
    {
        let explicit_message = ["message", "error", "detail", "reason"]
            .into_iter()
            .filter_map(|key| obj.get(key).and_then(Value::as_str))
            .map(str::trim)
            .find(|s| !s.is_empty());
        let is_unauth = st.eq_ignore_ascii_case("unavailable")
            || st.eq_ignore_ascii_case("unauthenticated")
            || explicit_message.is_some_and(says_signed_out);
        let message = explicit_message.unwrap_or(if is_unauth {
            "Not signed in — run `grok login` in a terminal"
        } else {
            "Grok CLI reported a quota error"
        });
        return Some(if is_unauth {
            QuotaReport::unavailable(bounded_provider_text(message))
        } else {
            QuotaReport::error(bounded_provider_text(message))
        });
    }

    let plan = obj
        .get("plan")
        .and_then(Value::as_str)
        .map(|s| s.replace(['\r', '\n'], " "))
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| title_case(&bounded_provider_text(s)));

    let mut windows = Vec::new();
    if let Some(used) = used {
        let (label, short_label) = grok_period_labels(obj.get("period").and_then(Value::as_str));
        let resets_at = ["resetsAt", "resets_at"]
            .into_iter()
            .find_map(|key| obj.get(key).and_then(Value::as_str))
            .and_then(parse_rfc3339_secs);
        windows.push(QuotaWindow {
            label: label.to_owned(),
            short_label: Some(short_label.to_owned()),
            model: None,
            used_percent: clamp_percent(used),
            resets_at,
            detail: None,
        });
    }

    let credits = ["payAsYouGo", "pay_as_you_go"]
        .into_iter()
        .find_map(|key| obj.get(key).and_then(Value::as_object))
        .and_then(parse_grok_pay_as_you_go);

    if windows.is_empty() && credits.is_none() {
        let message = if plan.is_none() && has_api_key {
            "API key mode — no subscription quota window"
        } else {
            "Grok reported no active quota windows"
        };
        return Some(QuotaReport {
            plan,
            ..QuotaReport::unavailable(message)
        });
    }
    Some(QuotaReport::ok(plan, windows, credits))
}

fn parse_grok_pay_as_you_go(payg: &serde_json::Map<String, Value>) -> Option<CreditInfo> {
    let mode = payg.get("mode").and_then(Value::as_str).unwrap_or("");
    let cents = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| payg.get(*k).and_then(Value::as_f64))
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|c| c / 100.0)
    };
    let used = cents(&["usedCents", "used_cents"]);
    if mode.eq_ignore_ascii_case("unlimited") {
        return Some(CreditInfo {
            label: "Pay-as-you-go".to_owned(),
            used,
            limit: None,
            remaining: None,
            currency: Some("USD".to_owned()),
            unlimited: true,
        });
    }
    if let Some(limit) = cents(&["limitCents", "limit_cents"]).filter(|&cap| cap > 0.0) {
        let spent = used.unwrap_or(0.0);
        return Some(CreditInfo {
            label: "Pay-as-you-go".to_owned(),
            used: Some(spent),
            limit: Some(limit),
            remaining: Some((limit - spent).max(0.0)),
            currency: Some("USD".to_owned()),
            unlimited: false,
        });
    }
    let remaining = cents(&["remainingCents", "remaining_cents"]).filter(|&bal| bal > 0.0)?;
    Some(CreditInfo {
        label: "Pay-as-you-go".to_owned(),
        used,
        limit: None,
        remaining: Some(remaining),
        currency: Some("USD".to_owned()),
        unlimited: false,
    })
}

fn probe_grok_stdio(
    program: &Path,
    cwd: &Path,
    search_path: &OsStr,
    has_api_key: bool,
) -> QuotaReport {
    let mut child = match Command::new(program)
        .args(["agent", "stdio"])
        .current_dir(cwd)
        .env("PATH", search_path)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            return QuotaReport::error(format!("could not start grok agent stdio: {error}"));
        }
    };

    let initialize = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","#,
        r#""params":{"protocolVersion":1,"clientCapabilities":"#,
        r#"{"fs":{"readTextFile":false,"writeTextFile":false},"#,
        r#""terminal":false,"elicitation":{"form":{}}}}}"#,
        "\n",
    );
    let result = query_stdio_server(
        &mut child,
        "grok agent stdio",
        initialize,
        collect_grok_reply,
    );
    drop(child::end(&mut child));

    match result {
        Ok(billing) => parse_grok_quota(billing.as_ref(), has_api_key),
        Err(message) => QuotaReport::error(message),
    }
}

/// Sends `_x.ai/billing` (`id: 2`) once `initialize` (`id: 1`) has answered, then reads
/// `grok agent stdio` lines until the billing reply arrives, stdout ends, or `initialize`
/// returned an error.
fn collect_grok_reply(
    stdin: &mut ChildStdin,
    stdout: ChildStdout,
) -> Result<Option<Value>, String> {
    // Grok loads its sign-in while it answers `initialize`. A billing request sent before that
    // reply fails with "Internal error", its data saying "no auth context" (grok 1.0.93,
    // 2026-11-27), so it waits for the reply.
    const BILLING: &str = concat!(
        r#"{"jsonrpc":"2.0","id":2,"method":"_x.ai/billing","params":{}}"#,
        "\n"
    );
    let mut billing = None;
    read_jsonrpc_replies(stdout, |id, msg| match id {
        1 => match rpc_init_error(&msg, "grok agent stdio") {
            Some(err) => Err(err),
            None => send_requests(stdin, "grok agent stdio", BILLING).map(|()| false),
        },
        2 => {
            billing = Some(msg);
            Ok(true)
        }
        _ => Ok(false),
    })?;
    Ok(billing)
}

/// Whether a provider's error `message` says the account is signed out or its credentials are
/// no good, rather than that the call failed.
fn says_signed_out(message: &str) -> bool {
    let message = message.to_lowercase();
    [
        "credential",
        "sign in",
        "signed in",
        "sign-in",
        "log in",
        "logged in",
        "login",
        "unauthenticated",
        "unauthorized",
        "not authenticated",
        "api key",
    ]
    .iter()
    .any(|words| message.contains(words))
}

fn parse_grok_quota(billing: Option<&Value>, has_api_key: bool) -> QuotaReport {
    // No reply at all is a failed call, not a missing quota source: the last good numbers stay.
    let Some(billing_msg) = billing else {
        return QuotaReport::error("Grok did not return billing data");
    };
    if let Some(error) = billing_msg.get("error").filter(|v| !v.is_null()) {
        if error.get("code").and_then(Value::as_i64) == Some(METHOD_NOT_FOUND) {
            return QuotaReport::unavailable("Update Grok CLI (`grok update`) to check live quota");
        }
        // Grok's `message` can be a bare "Internal error" whose `data` says what went wrong.
        let message = ["data", "message"]
            .into_iter()
            .filter_map(|key| error.get(key).and_then(Value::as_str))
            .map(str::trim)
            .find(|s| !s.is_empty())
            .unwrap_or("Not signed in — run `grok login` in a terminal");
        // Only signing in again ends an error about credentials: there is no quota to read.
        // Another (a billing service that timed out, say) keeps the last reading.
        return if says_signed_out(message) || message.starts_with("Not signed in") {
            QuotaReport::unavailable(bounded_provider_text(message))
        } else {
            QuotaReport::error(bounded_provider_text(message))
        };
    }
    let Some(result) = billing_msg.get("result").filter(|v| v.is_object()) else {
        return QuotaReport::error("Grok did not return billing data");
    };

    let plan = ["subscription_tier", "subscriptionTier"]
        .into_iter()
        .find_map(|key| result.get(key).and_then(Value::as_str))
        .map(|s| s.replace(['\r', '\n'], " "))
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| title_case(&bounded_provider_text(s)));

    let mut windows = Vec::new();
    let mut credits = None;
    if let Some(config) = result.get("config").filter(|v| v.is_object()) {
        // Only emit a window when `creditUsagePercent` is explicitly present: omitting it is
        // not 0% consumption.
        let used = ["creditUsagePercent", "credit_usage_percent"]
            .into_iter()
            .find_map(|key| config.get(key).and_then(Value::as_f64));
        if let Some(used) = used {
            let period = ["currentPeriod", "current_period"]
                .into_iter()
                .find_map(|key| config.get(key).filter(|v| v.is_object()));
            let (label, short_label) =
                grok_period_labels(period.and_then(|p| p.get("type")).and_then(Value::as_str));
            let resets_at = period
                .and_then(|p| p.get("end").and_then(Value::as_str))
                .or_else(|| config.get("billingPeriodEnd").and_then(Value::as_str))
                .and_then(parse_rfc3339_secs);
            windows.push(QuotaWindow {
                label: label.to_owned(),
                short_label: Some(short_label.to_owned()),
                model: None,
                used_percent: clamp_percent(used),
                resets_at,
                detail: None,
            });
        }
        credits = parse_grok_credits(config);
    }

    if windows.is_empty() && credits.is_none() {
        let message = if plan.is_none() && has_api_key {
            "API key mode — no subscription quota window"
        } else {
            "Grok reported no active quota windows"
        };
        return QuotaReport {
            plan,
            ..QuotaReport::unavailable(message)
        };
    }
    QuotaReport::ok(plan, windows, credits)
}

fn grok_period_labels(period_type: Option<&str>) -> (&'static str, &'static str) {
    match period_type
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("usage_period_type_daily" | "daily" | "1d" | "day") => ("Daily window", "1d"),
        Some("usage_period_type_weekly" | "weekly" | "week" | "wk") => ("Weekly window", "wk"),
        Some("usage_period_type_monthly" | "monthly" | "month" | "mo") => ("Monthly window", "mo"),
        _ => ("Usage window", "lim"),
    }
}

fn parse_grok_credits(config: &Value) -> Option<CreditInfo> {
    let amount = |keys: &[&str]| keys.iter().find_map(|key| cents_usd(config.get(*key)));
    if let Some(limit) = amount(&["onDemandCap", "on_demand_cap"]).filter(|&cap| cap > 0.0) {
        let used = amount(&["onDemandUsed", "on_demand_used"]).unwrap_or(0.0);
        return Some(CreditInfo {
            label: "On-demand".to_owned(),
            used: Some(used),
            limit: Some(limit),
            remaining: Some((limit - used).max(0.0)),
            currency: Some("USD".to_owned()),
            unlimited: false,
        });
    }
    let remaining = amount(&["prepaidBalance", "prepaid_balance"]).filter(|&bal| bal > 0.0)?;
    Some(CreditInfo {
        label: "Prepaid credits".to_owned(),
        used: None,
        limit: None,
        remaining: Some(remaining),
        currency: Some("USD".to_owned()),
        unlimited: false,
    })
}

/// Reads a `{ "val": <cents> }` billing wrapper into US dollars.
fn cents_usd(field: Option<&Value>) -> Option<f64> {
    let val = field?.get("val")?;
    let cents = val
        .as_f64()
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<f64>().ok()))?;
    (cents.is_finite() && cents >= 0.0).then_some(cents / 100.0)
}

/// Calls `/usr/bin/curl` with URL and headers supplied over stdin (`--config -`) so bearer
/// tokens never appear in process arguments. Returns `(http_status, body)`.
fn curl_json(
    method: &str,
    url: &str,
    headers: &[String],
    body: Option<&str>,
) -> std::result::Result<(u16, String), String> {
    const STATUS_MARK: &str = "\n__POSTIL_HTTP_STATUS__:";
    let mut config = String::new();
    config.push_str(&format!("url = {}\n", curl_quote(url)));
    config.push_str(&format!("request = {}\n", curl_quote(method)));
    for header in headers {
        config.push_str(&format!("header = {}\n", curl_quote(header)));
    }
    if let Some(body) = body {
        config.push_str(&format!("data-raw = {}\n", curl_quote(body)));
    }

    // One second under the hard kill, so curl normally stops itself and exits with code 28
    // ("the provider did not answer in time") before `run_timed` kills it.
    let curl_max_time = PROBE_TIMEOUT
        .saturating_sub(Duration::from_secs(1))
        .as_secs()
        .to_string();
    let output = run_timed(
        Command::new("/usr/bin/curl").args([
            // curl honours `--disable` only as its first argument. It skips the user's
            // `~/.curlrc`, which could log the Authorization header to a file
            // (`--trace-ascii`) or change the reply's shape (`--include`).
            "--disable",
            "--silent",
            "--max-time",
            &curl_max_time,
            "--write-out",
            &format!("{STATUS_MARK}%{{http_code}}"),
            "--config",
            "-",
        ]),
        Some(config.as_bytes()),
        PROBE_TIMEOUT,
    )?;
    // `run_timed` discards curl's stderr, which can echo request details; the page gets a
    // fixed message per failure instead.
    if !output.status.success() {
        return Err(curl_failure(output.status.code()));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some((response_body, status_text)) = stdout.rsplit_once(STATUS_MARK) else {
        return Err("curl gave no HTTP status for the quota request".to_owned());
    };
    let status = status_text
        .trim()
        .parse::<u16>()
        .map_err(|_| "curl gave no HTTP status for the quota request".to_owned())?;
    Ok((status, response_body.to_owned()))
}

/// A fixed message for curl's exit `code` (`None` when a signal stopped it). The codes are
/// the ones `man curl` lists under EXIT CODES.
fn curl_failure(code: Option<i32>) -> String {
    match code {
        Some(6) => "cannot resolve the provider's host: check the network".to_owned(),
        Some(7) => "cannot connect to the provider: check the network".to_owned(),
        Some(28) => "the provider did not answer in time".to_owned(),
        Some(35 | 60) => "secure connection to the provider failed".to_owned(),
        Some(code) => format!("quota request failed (curl exit code {code})"),
        None => "quota request was stopped by a signal".to_owned(),
    }
}

/// `value` as one double-quoted curl config value: `\` and `"` are escaped, and a line break
/// becomes a space, so a token cannot end the value or start a new option line.
fn curl_quote(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' => out.push(' '),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

/// Maximum bytes read from a quota probe child's stdout so a runaway probe cannot exhaust memory.
const MAX_PROBE_STDOUT_BYTES: usize = 256 * 1024;

/// Maximum bytes kept of what `security` prints to stderr: why it failed, in a line or two.
const MAX_KEPT_STDERR_BYTES: usize = 16 * 1024;

/// Runs `cmd` in its own process group with optional stdin bytes and a hard `timeout`,
/// killing the entire process group if the timeout elapses ([`child::run`]). The error says
/// which step failed: starting the program, or waiting for it. Its stderr is
/// discarded: curl's can echo request details ([`run_timed_keeping_stderr`] keeps it).
fn run_timed(
    cmd: &mut Command,
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
) -> Result<Output, String> {
    run_timed_as(cmd, stdin_bytes, timeout, false)
}

/// As [`run_timed`], with the start of its stderr in the output: `security -i` exits 0 when
/// a command in it failed, and says so only there.
#[cfg(target_os = "macos")]
fn run_timed_keeping_stderr(
    cmd: &mut Command,
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
) -> Result<Output, String> {
    run_timed_as(cmd, stdin_bytes, timeout, true)
}

fn run_timed_as(
    cmd: &mut Command,
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    keep_stderr: bool,
) -> Result<Output, String> {
    let program = cmd.get_program().to_string_lossy().into_owned();
    // A helper the probe left in its group is killed once the output ended.
    let limits = child::Limits {
        timeout,
        stdout: Keep::Head(MAX_PROBE_STDOUT_BYTES),
        stderr: keep_stderr.then_some(Keep::Head(MAX_KEPT_STDERR_BYTES)),
        end_group: true,
    };
    match child::run(cmd, stdin_bytes, &limits, None) {
        child::Outcome::NotStarted(error) => Err(format!("cannot start {program}: {error}")),
        child::Outcome::TimedOut => Err(format!("{program} timed out after {timeout:?}")),
        child::Outcome::Exited(exit) => Ok(Output {
            status: exit
                .status
                .ok_or_else(|| format!("cannot wait for {program}"))?,
            stdout: exit.stdout,
            stderr: exit.stderr,
        }),
    }
}

/// Most characters of provider-written text a quota message keeps. Arbitrary: about two
/// lines of the quota card, enough for an error sentence, and it bounds what the cache holds
/// and the page shows when a provider sends a long reply.
const MAX_PROVIDER_TEXT_CHARS: usize = 160;

/// `text` cut to [`MAX_PROVIDER_TEXT_CHARS`] characters, ending in "…" when it was cut.
fn bounded_provider_text(text: &str) -> String {
    let mut chars = text.chars();
    let kept: String = chars.by_ref().take(MAX_PROVIDER_TEXT_CHARS).collect();
    if chars.next().is_some() {
        format!("{kept}…")
    } else {
        kept
    }
}

fn clamp_percent(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (value.clamp(0.0, 100.0) * 10.0).round() / 10.0
}

fn title_case(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().chain(chars).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_app_server_rate_limits() {
        let account = serde_json::json!({
            "id": 2,
            "result": { "authMode": "chatgpt", "planType": "plus" }
        });
        let limits = serde_json::json!({
            "id": 3,
            "result": {
                "rateLimits": {
                    "primary": {
                        "usedPercent": 21.0, "windowDurationMins": 300, "resetsAt": 1_795_620_000
                    },
                    "secondary": {
                        "usedPercent": 48.0, "windowDurationMins": 10080, "resetsAt": 1_796_000_000
                    },
                    "credits": { "hasCredits": true, "unlimited": false, "balance": "12.50" }
                }
            }
        });
        let report = parse_codex_quota(Some(&account), Some(&limits));
        assert_eq!(report.status, QuotaStatus::Ok);
        assert_eq!(report.plan.as_deref(), Some("Plus"));
        assert_eq!(report.windows.len(), 2);
        assert_eq!(report.windows[0].label, "5-hour window");
        assert_eq!(report.windows[1].label, "7-day window");
        assert!((report.credits.unwrap().remaining.unwrap() - 12.5).abs() < 1e-6);
    }

    /// A probe whose first call waits until `release` is sent to it, and that reports which
    /// call each result came from.
    fn gated_poller() -> (QuotaPoller, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (release, gate) = mpsc::channel::<()>();
        let (entered, started) = mpsc::channel::<()>();
        let gate = Mutex::new(Some((gate, entered)));
        let calls = Mutex::new(0_u32);
        let poller = QuotaPoller::new(move |_, _| {
            let call = {
                let mut calls = lock(&calls);
                *calls += 1;
                *calls
            };
            let first = lock(&gate).take();
            if let Some((gate, entered)) = first {
                entered.send(()).unwrap();
                gate.recv().unwrap();
            }
            QuotaReport::unavailable(format!("call {call}"))
        });
        (poller, started, release)
    }

    /// Claude's report from one `query` of `poller`.
    fn claude(poller: &QuotaPoller, fetch: QuotaFetch) -> QuotaReport {
        let mut reports = poller.query(&["Claude"], OsStr::new(""), fetch);
        reports
            .remove("Claude")
            .expect("query answers for every name")
    }

    #[test]
    fn poller_drops_the_result_of_a_probe_that_a_newer_one_replaced() {
        let (poller, started, release) = gated_poller();
        let poller = poller.with_loading_timeout(Duration::ZERO);

        assert_eq!(
            claude(&poller, QuotaFetch::Cached).status,
            QuotaStatus::Loading
        );
        started.recv().unwrap();
        // The first probe is still in flight, and a zero loading timeout lets this poll
        // start a second one.
        let _ = claude(&poller, QuotaFetch::Cached);
        let mut probes = poller.take_probes();
        assert_eq!(probes.len(), 2);
        probes.pop().unwrap().join().unwrap();

        release.send(()).unwrap();
        probes.pop().unwrap().join().unwrap();
        assert_eq!(
            claude(&poller, QuotaFetch::Cached).message.as_deref(),
            Some("call 2"),
            "the replaced first probe finished last and must not overwrite the second"
        );
    }

    #[test]
    fn refresh_keeps_a_probe_in_flight_and_reprobes_a_finished_entry() {
        let (poller, started, release) = gated_poller();

        let _ = claude(&poller, QuotaFetch::Cached);
        started.recv().unwrap();
        let during = claude(&poller, QuotaFetch::Refresh);
        assert_eq!(during.status, QuotaStatus::Loading);
        release.send(()).unwrap();
        poller.join_probes();
        let first = claude(&poller, QuotaFetch::Cached);
        assert_eq!(first.message.as_deref(), Some("call 1"));

        let after = claude(&poller, QuotaFetch::Refresh);
        assert_eq!(after.status, QuotaStatus::Loading);
        poller.join_probes();
        let second = claude(&poller, QuotaFetch::Cached);
        assert_eq!(second.message.as_deref(), Some("call 2"));
    }

    #[test]
    fn poller_preserves_last_ok_quota_during_refresh_and_on_transient_error() {
        let step = Mutex::new(0_u32);
        let poller = QuotaPoller::new(move |_, _| {
            let n = {
                let mut guard = lock(&step);
                *guard += 1;
                *guard
            };
            match n {
                1 => QuotaReport {
                    status: QuotaStatus::Ok,
                    plan: Some("Max".to_owned()),
                    windows: vec![QuotaWindow {
                        label: "5-hour session".to_owned(),
                        short_label: Some("5h".to_owned()),
                        model: None,
                        used_percent: 42.0,
                        resets_at: Some(1_800_000_000),
                        detail: None,
                    }],
                    credits: None,
                    message: None,
                    fetched_at: Some(1_795_000_000),
                    retry_after: None,
                },
                2 => QuotaReport::error("Claude usage endpoint returned HTTP 429"),
                3 => QuotaReport {
                    status: QuotaStatus::Ok,
                    plan: Some("Max".to_owned()),
                    windows: vec![QuotaWindow {
                        label: "5-hour session".to_owned(),
                        short_label: Some("5h".to_owned()),
                        model: None,
                        used_percent: 55.0,
                        resets_at: Some(1_800_000_000),
                        detail: None,
                    }],
                    credits: None,
                    message: None,
                    fetched_at: Some(1_795_000_300),
                    retry_after: None,
                },
                _ => QuotaReport::unavailable("Session expired"),
            }
        });

        // Initial probe succeeds.
        assert_eq!(
            claude(&poller, QuotaFetch::Cached).status,
            QuotaStatus::Loading
        );
        poller.join_probes();
        let ok = claude(&poller, QuotaFetch::Cached);
        assert_eq!(ok.status, QuotaStatus::Ok);
        assert!((ok.windows[0].used_percent - 42.0).abs() < 1e-6);

        // Refresh starts probe 2 while returning Loading with the previous good snapshot.
        let refreshing = claude(&poller, QuotaFetch::Refresh);
        assert_eq!(refreshing.status, QuotaStatus::Loading);
        assert_eq!(refreshing.plan.as_deref(), Some("Max"));
        assert_eq!(refreshing.windows.len(), 1);
        assert!((refreshing.windows[0].used_percent - 42.0).abs() < 1e-6);
        assert_eq!(refreshing.fetched_at, Some(1_795_000_000));

        // Probe 2 fails transiently (HTTP 429): status is Error with message, but windows survive.
        poller.join_probes();
        let failed = claude(&poller, QuotaFetch::Cached);
        assert_eq!(failed.status, QuotaStatus::Error);
        assert_eq!(
            failed.message.as_deref(),
            Some("Claude usage endpoint returned HTTP 429")
        );
        assert_eq!(failed.plan.as_deref(), Some("Max"));
        assert_eq!(failed.windows.len(), 1);
        assert!((failed.windows[0].used_percent - 42.0).abs() < 1e-6);
        assert_eq!(failed.fetched_at, Some(1_795_000_000));

        // Probe 3 succeeds and updates the cached snapshot.
        let _ = claude(&poller, QuotaFetch::Refresh);
        poller.join_probes();
        let updated = claude(&poller, QuotaFetch::Cached);
        assert_eq!(updated.status, QuotaStatus::Ok);
        assert!((updated.windows[0].used_percent - 55.0).abs() < 1e-6);
        assert_eq!(updated.message, None);

        // Probe 4 returns Unavailable (signed out): clears last_ok windows.
        let _ = claude(&poller, QuotaFetch::Refresh);
        poller.join_probes();
        let unavail = claude(&poller, QuotaFetch::Cached);
        assert_eq!(unavail.status, QuotaStatus::Unavailable);
        assert_eq!(unavail.windows, Vec::new());
    }

    #[test]
    fn poller_respects_cache_ttl_and_shorter_error_ttl() {
        let calls = Arc::new(Mutex::new(0_u32));
        let counter = Arc::clone(&calls);
        let poller = QuotaPoller::new(move |_, _| {
            let mut guard = lock(&counter);
            *guard += 1;
            if *guard == 1 {
                QuotaReport::error("temporary failure")
            } else {
                QuotaReport {
                    status: QuotaStatus::Ok,
                    plan: None,
                    windows: vec![QuotaWindow {
                        label: "5h".to_owned(),
                        short_label: Some("5h".to_owned()),
                        model: None,
                        used_percent: 10.0,
                        resets_at: None,
                        detail: None,
                    }],
                    credits: None,
                    message: None,
                    fetched_at: Some(1_795_000_000),
                    retry_after: None,
                }
            }
        })
        .with_cache_ttls(Duration::from_secs(300), Duration::ZERO);

        // First probe returns Error; with zero error_cache_ttl, the next Cached query retries.
        let _ = claude(&poller, QuotaFetch::Cached);
        poller.join_probes();
        assert_eq!(*lock(&calls), 1);

        let retry = claude(&poller, QuotaFetch::Cached);
        assert_eq!(retry.status, QuotaStatus::Loading);
        poller.join_probes();
        assert_eq!(*lock(&calls), 2);

        // Now that it succeeded, repeated Cached queries within cache_ttl do not re-probe.
        let cached = claude(&poller, QuotaFetch::Cached);
        assert_eq!(cached.status, QuotaStatus::Ok);
        assert_eq!(*lock(&calls), 2);
    }

    #[test]
    fn poller_honors_retry_after_on_rate_limited_errors() {
        let calls = Arc::new(Mutex::new(0_u32));
        let counter = Arc::clone(&calls);
        let poller = QuotaPoller::new(move |_, _| {
            let n = {
                let mut guard = lock(&counter);
                *guard += 1;
                *guard
            };
            match n {
                1 => QuotaReport {
                    status: QuotaStatus::Ok,
                    plan: Some("Max".to_owned()),
                    windows: vec![QuotaWindow {
                        label: "5-hour session".to_owned(),
                        short_label: Some("5h".to_owned()),
                        model: None,
                        used_percent: 33.0,
                        resets_at: Some(1_800_000_000),
                        detail: None,
                    }],
                    credits: None,
                    message: None,
                    fetched_at: Some(1_795_000_000),
                    retry_after: None,
                },
                2 => QuotaReport::rate_limited("rate limited", Duration::from_mins(5)),
                _ => QuotaReport::rate_limited("expired cooldown", Duration::ZERO),
            }
        })
        .with_cache_ttls(Duration::from_mins(5), Duration::ZERO);

        // Probe 1 succeeds so `last_ok` is populated.
        let _ = claude(&poller, QuotaFetch::Cached);
        poller.join_probes();
        assert_eq!(*lock(&calls), 1);

        // Probe 2 fails with rate_limited: `store` preserves `last_ok` windows AND `retry_after`.
        let _ = claude(&poller, QuotaFetch::Refresh);
        poller.join_probes();
        assert_eq!(*lock(&calls), 2);

        // Even with zero error_cache_ttl, retry_after keeps Cached from re-probing.
        let cached = claude(&poller, QuotaFetch::Cached);
        assert_eq!(cached.status, QuotaStatus::Error);
        assert_eq!(cached.message.as_deref(), Some("rate limited"));
        assert_eq!(cached.windows.len(), 1);
        assert_eq!(cached.retry_after, Some(Duration::from_mins(5)));
        assert_eq!(*lock(&calls), 2);

        // Explicit Refresh still probes (e.g. after user runs `claude` in a terminal).
        let _ = claude(&poller, QuotaFetch::Refresh);
        poller.join_probes();
        assert_eq!(*lock(&calls), 3);

        // Once retry_after has elapsed (Duration::ZERO), Cached re-probes again.
        let retry = claude(&poller, QuotaFetch::Cached);
        assert_eq!(retry.status, QuotaStatus::Loading);
        poller.join_probes();
        assert_eq!(*lock(&calls), 4);
    }

    #[test]
    fn codex_names_each_window_by_its_length() {
        let window =
            |mins: u64| serde_json::json!({ "usedPercent": 1.0, "windowDurationMins": mins });
        let labels = |bucket: Value| {
            let mut out = Vec::new();
            collect_codex_bucket(&bucket, None, &mut out);
            out.into_iter().map(|win| win.label).collect::<Vec<_>>()
        };
        assert_eq!(
            labels(serde_json::json!({ "primary": window(45), "secondary": window(2880) })),
            ["45-min window", "2-day window"]
        );
        assert_eq!(
            labels(serde_json::json!({ "primary": window(90), "secondary": window(0) })),
            ["1-hour window", "7-day window"]
        );
    }

    #[test]
    fn codex_lists_per_model_buckets_but_not_a_second_copy_of_the_main_one() {
        let bucket = |used: f64| serde_json::json!({ "primary": { "usedPercent": used } });
        let by_id = serde_json::json!({
            "codex": bucket(10.0),
            "gpt-5": { "limitName": "GPT-5", "primary": { "usedPercent": 20.0 } },
            "o3": { "limitName": "", "primary": { "usedPercent": 30.0 } },
        });
        let labels = |result: Value| {
            let limits = serde_json::json!({ "result": result });
            parse_codex_quota(None, Some(&limits))
                .windows
                .into_iter()
                .map(|win| win.label)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(serde_json::json!({ "rateLimits": bucket(10.0), "rateLimitsByLimitId": by_id })),
            [
                "5-hour window",
                "GPT-5 (5-hour window)",
                "o3 (5-hour window)"
            ]
        );
        assert_eq!(
            labels(serde_json::json!({ "rateLimitsByLimitId": by_id })),
            [
                "codex (5-hour window)",
                "GPT-5 (5-hour window)",
                "o3 (5-hour window)"
            ]
        );
    }

    #[test]
    fn codex_credits_show_when_held_or_unlimited() {
        let credits = |has: bool, unlimited: bool| {
            parse_codex_credits(&serde_json::json!({
                "credits": { "hasCredits": has, "unlimited": unlimited }
            }))
        };
        assert!(credits(false, false).is_none());
        assert!(credits(true, false).is_some_and(|info| !info.unlimited));
        assert!(credits(false, true).is_some_and(|info| info.unlimited));
    }

    #[test]
    fn probe_codex_talks_json_rpc_over_stdio_to_app_server_script() {
        use std::os::unix::fs::PermissionsExt;

        let dir = crate::testing::TempDir::new("codex-app-server");
        let script = dir.path().join("codex");
        fs::write(
            &script,
            concat!(
                "#!/bin/sh\n",
                "saw_initialized=0\n",
                "while IFS= read -r line; do\n",
                "  case \"$line\" in\n",
                "    *'\"method\":\"initialize\"'*)\n",
                "      printf '{\"jsonrpc\":\"2.0\",\"id\":1,",
                "\"result\":{\"userAgent\":\"test\"}}\\n'\n",
                "      ;;\n",
                "    *'\"method\":\"initialized\"'*)\n",
                "      saw_initialized=1\n",
                "      ;;\n",
                "    *'\"method\":\"account/read\"'*)\n",
                "      printf '{\"jsonrpc\":\"2.0\",\"id\":2,",
                "\"result\":{\"authMode\":\"chatgpt\",\"planType\":\"plus\"}}\\n'\n",
                "      ;;\n",
                "    *'\"method\":\"account/rateLimits/read\"'*)\n",
                "      if [ \"$saw_initialized\" = \"1\" ]; then\n",
                "        printf '{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"rateLimits\":",
                "{\"primary\":{\"usedPercent\":33.0,\"windowDurationMins\":300,",
                "\"resetsAt\":1800000000}}}}\\n'\n",
                "      fi\n",
                "      ;;\n",
                "  esac\n",
                "done\n",
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let report = probe_codex(dir.path().as_os_str());
        assert_eq!(report.status, QuotaStatus::Ok, "{report:?}");
        assert_eq!(report.plan.as_deref(), Some("Plus"));
        assert_eq!(report.windows.len(), 1);
        assert!((report.windows[0].used_percent - 33.0).abs() < 1e-6);
    }

    #[test]
    fn probe_codex_reports_the_error_initialize_returned() {
        use std::os::unix::fs::PermissionsExt;

        let dir = crate::testing::TempDir::new("codex-init-error");
        let script = dir.path().join("codex");
        fs::write(
            &script,
            concat!(
                "#!/bin/sh\n",
                "read -r line\n",
                "printf '{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"message\":\"too old\"}}\\n'\n",
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let report = probe_codex(dir.path().as_os_str());
        assert_eq!(report.status, QuotaStatus::Error);
        assert_eq!(report.message.as_deref(), Some("too old"));
    }

    #[test]
    fn a_failed_curl_request_reports_a_fixed_message_not_curl_output() {
        // Nothing listens on port 1, so curl exits with code 7 and an error on stderr.
        let error = curl_json("GET", "http://127.0.0.1:1/", &[], None).unwrap_err();
        assert_eq!(error, "cannot connect to the provider: check the network");
    }

    #[test]
    fn codex_error_text_is_cut_to_the_bound() {
        let at_bound = "é".repeat(MAX_PROVIDER_TEXT_CHARS);
        let over = format!("{at_bound}x");
        let limits = serde_json::json!({ "id": 3, "error": { "message": over } });
        let report = parse_codex_quota(None, Some(&limits));
        assert_eq!(report.message, Some(format!("{at_bound}…")));

        let limits = serde_json::json!({ "id": 3, "error": { "message": at_bound } });
        let report = parse_codex_quota(None, Some(&limits));
        assert_eq!(report.message.as_deref(), Some(at_bound.as_str()));
    }

    #[test]
    fn a_failed_limits_call_is_an_error_that_keeps_the_last_numbers_not_a_sign_out() {
        for limits in [
            None,
            Some(serde_json::json!({ "id": 3, "error": { "message": "offline" } })),
            Some(serde_json::json!({ "id": 3 })),
        ] {
            let report = parse_codex_quota(None, limits.as_ref());
            assert_eq!(report.status, QuotaStatus::Error, "{limits:?}");
        }
        let report = parse_codex_quota(None, Some(&serde_json::json!({ "id": 3, "error": {} })));
        assert_eq!(
            report.message.as_deref(),
            Some("Codex could not read its rate limits")
        );
        // Signed in: the same failure keeps the last numbers.
        let signed_in =
            serde_json::json!({ "id": 2, "result": { "account": { "type": "chatgpt" } } });
        let offline = serde_json::json!({ "id": 3, "error": { "message": "offline" } });
        let report = parse_codex_quota(Some(&signed_in), Some(&offline));
        assert_eq!(report.status, QuotaStatus::Error);
        // An account read that names no account is a sign-out: no quota to read.
        let signed_out = serde_json::json!({ "id": 2, "result": { "account": null } });
        let report = parse_codex_quota(Some(&signed_out), Some(&offline));
        assert_eq!(report.status, QuotaStatus::Unavailable, "{report:?}");
        assert!(report.message.unwrap().contains("codex login"));
        // Signed in, with limits that name no window: no quota to read, and no sign-out said.
        let empty = serde_json::json!({ "id": 3, "result": { "rateLimits": null } });
        let report = parse_codex_quota(Some(&signed_in), Some(&empty));
        assert_eq!(report.status, QuotaStatus::Unavailable, "{report:?}");
        assert_eq!(
            report.message.as_deref(),
            Some("Codex reported no active quota windows")
        );
        for billing in [None, Some(serde_json::json!({ "id": 2, "result": null }))] {
            let report = parse_grok_quota(billing.as_ref(), false);
            assert_eq!(report.status, QuotaStatus::Error, "{billing:?}");
        }
    }

    #[test]
    fn curl_quote_keeps_a_hostile_token_inside_one_config_value() {
        let token = "a\"b\\c\nurl = \"https://evil.example\"\r";
        let quoted = curl_quote(token);
        assert_eq!(quoted, r#""a\"b\\c url = \"https://evil.example\" ""#);
        assert!(
            !quoted.contains(['\n', '\r']),
            "a newline would start a new option"
        );
    }

    #[test]
    fn a_probe_s_helper_left_in_its_group_ends_with_it() {
        let output = run_timed(
            Command::new("/bin/sh").args(["-c", "/bin/sleep 30 >/dev/null 2>&1 & echo $!"]),
            None,
            PROBE_TIMEOUT,
        )
        .unwrap();
        let pid = String::from_utf8(output.stdout).unwrap();
        let alive = || {
            Command::new("/bin/kill")
                .args(["-0", pid.trim()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(), "the helper {} still runs", pid.trim());
    }

    #[test]
    fn run_timed_handles_helper_holding_stderr_and_detached_grandchild_timeout() {
        // A helper in the probe's process group that inherits stderr (but not stdout) must not
        // turn a successful probe into a false timeout.
        let output = run_timed(
            Command::new("/bin/sh").args(["-c", "/bin/sleep 30 >/dev/null & echo ok"]),
            None,
            Duration::from_secs(2),
        )
        .expect("probe whose helper holds stderr still succeeds");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok");

        // A grandchild that starts a new session (`setsid`) escapes `kill_group` and keeps
        // stdout open; `run_timed` must return a timeout promptly without hanging on `join()`.
        if std::path::Path::new("/usr/bin/perl").exists() {
            let started = Instant::now();
            let err = run_timed(
                Command::new("/usr/bin/perl").args([
                    "-MPOSIX",
                    "-e",
                    "my $p = fork(); if ($p == 0) { POSIX::setsid(); sleep 2; exit 0; } sleep 2;",
                ]),
                None,
                Duration::from_millis(80),
            )
            .unwrap_err();
            assert!(err.contains("timed out"), "{err}");
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "timeout path waited for detached grandchild: {:?}",
                started.elapsed()
            );
        }
    }

    #[test]
    fn a_pipe_held_open_after_a_probe_exits_does_not_turn_its_answer_into_a_timeout() {
        // A helper left with the probe's standard output: the pipe does not end when the
        // probe exits, as when another process inherited it.
        let started = Instant::now();
        let output = run_timed(
            Command::new("/bin/sh").args(["-c", "/bin/sleep 20 & echo said; exit 3"]),
            None,
            Duration::from_secs(10),
        )
        .expect("answered after the grace, not the timeout");
        assert_eq!(output.stdout, b"said\n");
        assert_eq!(output.status.code(), Some(3));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn run_timed_says_whether_the_program_did_not_start_or_timed_out() {
        let missing = run_timed(
            &mut Command::new("/nonexistent/postil-test-program"),
            None,
            PROBE_TIMEOUT,
        )
        .unwrap_err();
        assert!(
            missing.starts_with("cannot start /nonexistent/"),
            "{missing}"
        );

        let slow = run_timed(
            Command::new("/bin/sh").args(["-c", "sleep 5"]),
            None,
            Duration::from_millis(50),
        )
        .unwrap_err();
        assert_eq!(slow, "/bin/sh timed out after 50ms");
    }

    #[test]
    fn parses_grok_weekly_quota_credits_and_missing_percent() {
        let weekly = serde_json::json!({
            "id": 2,
            "error": null,
            "result": {
                "config": {
                    "creditUsagePercent": 12.0,
                    "currentPeriod": {
                        "type": "USAGE_PERIOD_TYPE_WEEKLY",
                        "start": "2026-11-24T08:37:24.596441+00:00",
                        "end": "2026-12-01T08:37:24.596441+00:00"
                    },
                    "onDemandCap": { "val": 0 },
                    "onDemandUsed": { "val": 0 },
                    "prepaidBalance": { "val": 0 },
                    "isUnifiedBillingUser": true
                },
                "subscription_tier": "SuperGrok Heavy"
            }
        });
        let report = parse_grok_quota(Some(&weekly), false);
        assert_eq!(report.status, QuotaStatus::Ok);
        assert_eq!(report.plan.as_deref(), Some("SuperGrok Heavy"));
        assert_eq!(report.windows.len(), 1);
        assert_eq!(report.windows[0].label, "Weekly window");
        assert!((report.windows[0].used_percent - 12.0).abs() < 1e-6);
        assert!(report.windows[0].resets_at.is_some());
        assert!(report.credits.is_none());

        // On-demand budget cap and used cents convert to USD; omitting creditUsagePercent does
        // not fabricate a 0% window.
        let on_demand = serde_json::json!({
            "id": 2,
            "result": {
                "config": {
                    "on_demand_cap": { "val": 5000 },
                    "on_demand_used": { "val": 1250 },
                    "prepaid_balance": { "val": 900 }
                },
                "subscription_tier": null,
                "subscriptionTier": "  free\ntier  "
            }
        });
        let report = parse_grok_quota(Some(&on_demand), false);
        assert_eq!(report.status, QuotaStatus::Ok);
        assert_eq!(report.plan.as_deref(), Some("Free tier"));
        assert_eq!(report.windows.len(), 0);
        let credits = report.credits.unwrap();
        assert_eq!(credits.label, "On-demand");
        assert_eq!(credits.currency.as_deref(), Some("USD"));
        assert!(!credits.unlimited);
        assert!((credits.used.unwrap() - 12.5).abs() < 1e-6);
        assert!((credits.limit.unwrap() - 50.0).abs() < 1e-6);
        assert!((credits.remaining.unwrap() - 37.5).abs() < 1e-6);

        // Over-limit on-demand spend clamps remaining to 0; prepaid credits parse trimmed strings.
        let over = serde_json::json!({
            "result": { "config": { "onDemandCap": { "val": 1000 }, "onDemandUsed": { "val": 1500 } } }
        });
        let over_credits = parse_grok_quota(Some(&over), false).credits.unwrap();
        assert!((over_credits.remaining.unwrap()).abs() < 1e-6);

        let prepaid = serde_json::json!({
            "result": { "config": { "prepaidBalance": { "val": " 2500 " } } }
        });
        let prepaid_credits = parse_grok_quota(Some(&prepaid), false).credits.unwrap();
        assert_eq!(prepaid_credits.label, "Prepaid credits");
        assert_eq!(prepaid_credits.currency.as_deref(), Some("USD"));
        assert!(!prepaid_credits.unlimited);
        assert!((prepaid_credits.remaining.unwrap() - 25.0).abs() < 1e-6);
    }

    /// Only a Grok billing error about credentials drops the last reading.
    #[test]
    fn a_grok_billing_error_keeps_the_last_reading_unless_it_says_signed_out() {
        let blank_err =
            serde_json::json!({ "id": 2, "error": { "code": -32000, "message": "  " } });
        let internal = serde_json::json!({
            "id": 2,
            "error": {
                "code": -32603,
                "message": "Internal error",
                "data": "Billing service error: Invalid or expired credentials"
            }
        });
        let report = parse_grok_quota(Some(&internal), false);
        assert_eq!(
            report.status,
            QuotaStatus::Unavailable,
            "signed out: no quota"
        );
        assert_eq!(
            parse_grok_quota(Some(&blank_err), false).status,
            QuotaStatus::Unavailable
        );
        // A billing service that failed keeps the last reading, and is asked again soon.
        let upstream = serde_json::json!({
            "id": 2,
            "error": {
                "code": -32603,
                "message": "Internal error",
                "data": "Billing service error: upstream timeout"
            }
        });
        let report = parse_grok_quota(Some(&upstream), false);
        assert_eq!(report.status, QuotaStatus::Error, "{report:?}");
        assert_eq!(
            report.message.as_deref(),
            Some("Billing service error: upstream timeout")
        );
    }

    #[test]
    fn grok_quota_handles_fallbacks_errors_and_api_key_modes() {
        assert_eq!(
            parse_grok_quota(None, false).message.as_deref(),
            Some("Grok did not return billing data")
        );
        assert_eq!(
            parse_grok_quota(Some(&serde_json::json!({ "id": 2, "result": null })), false)
                .message
                .as_deref(),
            Some("Grok did not return billing data")
        );

        let unsupported = serde_json::json!({
            "id": 2,
            "error": { "code": METHOD_NOT_FOUND, "message": "Method not found" }
        });
        assert!(
            parse_grok_quota(Some(&unsupported), false)
                .message
                .unwrap()
                .contains("grok update")
        );

        let blank_err =
            serde_json::json!({ "id": 2, "error": { "code": -32000, "message": "  " } });
        assert_eq!(
            parse_grok_quota(Some(&blank_err), false).message.as_deref(),
            Some("Not signed in — run `grok login` in a terminal")
        );
        let internal = serde_json::json!({
            "id": 2,
            "error": {
                "code": -32603,
                "message": "Internal error",
                "data": "Billing service error: Invalid or expired credentials"
            }
        });
        let report = parse_grok_quota(Some(&internal), false);
        assert_eq!(
            report.message.as_deref(),
            Some("Billing service error: Invalid or expired credentials")
        );
        let long_msg = "x".repeat(MAX_PROVIDER_TEXT_CHARS + 5);
        let auth_err =
            serde_json::json!({ "id": 2, "error": { "code": -32000, "message": long_msg } });
        assert_eq!(
            parse_grok_quota(Some(&auth_err), false)
                .message
                .unwrap()
                .chars()
                .count(),
            MAX_PROVIDER_TEXT_CHARS + 1
        );

        // Null primary fields fall back to snake_case / billingPeriodEnd; percent is clamped;
        // overlong plan names are bounded.
        let fallback = serde_json::json!({
            "result": {
                "subscription_tier": "p".repeat(MAX_PROVIDER_TEXT_CHARS + 10),
                "config": {
                    "creditUsagePercent": null,
                    "credit_usage_percent": 140.0,
                    "currentPeriod": null,
                    "current_period": { "type": "USAGE_PERIOD_TYPE_MONTHLY", "end": null },
                    "billingPeriodEnd": "2026-12-31T00:00:00Z"
                }
            }
        });
        let report = parse_grok_quota(Some(&fallback), false);
        assert_eq!(report.windows[0].label, "Monthly window");
        assert!((report.windows[0].used_percent - 100.0).abs() < 1e-6);
        assert!(report.windows[0].resets_at.is_some());
        assert_eq!(
            report.plan.unwrap().chars().count(),
            MAX_PROVIDER_TEXT_CHARS + 1
        );
        assert_eq!(grok_period_labels(Some("OTHER")), ("Usage window", "lim"));

        // Empty windows/credits matrix over (plan, has_api_key).
        let empty_no_plan = serde_json::json!({ "result": { "config": {} } });
        assert_eq!(
            parse_grok_quota(Some(&empty_no_plan), false)
                .message
                .as_deref(),
            Some("Grok reported no active quota windows")
        );
        assert_eq!(
            parse_grok_quota(Some(&empty_no_plan), true)
                .message
                .as_deref(),
            Some("API key mode — no subscription quota window")
        );
        let empty_with_plan = serde_json::json!({
            "result": { "subscription_tier": "SuperGrok", "config": {} }
        });
        let with_plan = parse_grok_quota(Some(&empty_with_plan), true);
        assert_eq!(with_plan.plan.as_deref(), Some("SuperGrok"));
        assert_eq!(
            with_plan.message.as_deref(),
            Some("Grok reported no active quota windows")
        );
    }

    #[test]
    fn cents_usd_and_probe_agent_boundaries() {
        assert_eq!(cents_usd(None), None);
        assert_eq!(cents_usd(Some(&serde_json::json!({}))), None);
        assert_eq!(cents_usd(Some(&serde_json::json!({ "val": 0 }))), Some(0.0));
        assert_eq!(cents_usd(Some(&serde_json::json!({ "val": -1 }))), None);
        assert_eq!(cents_usd(Some(&serde_json::json!({ "val": "NaN" }))), None);
        assert_eq!(cents_usd(Some(&serde_json::json!({ "val": "inf" }))), None);

        let empty_dir = crate::testing::TempDir::new("quota-empty-path");
        let empty = empty_dir.path().as_os_str();
        assert_eq!(
            probe_agent("Grok", empty).message.as_deref(),
            Some("Grok CLI not found on PATH")
        );
        assert_eq!(
            probe_agent("Antigravity", empty).message.as_deref(),
            Some("Antigravity CLI (`agy`) not found on PATH")
        );
        assert!(
            probe_agent("OpenCode", empty)
                .message
                .unwrap()
                .contains("OpenCode")
        );
        assert_eq!(
            probe_agent("Other", empty).message.as_deref(),
            Some("No provider quota source")
        );
    }

    #[test]
    fn parses_antigravity_usage_groups_orders_5h_before_weekly_and_skips_epoch_zero() {
        let json = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.8081,
                                    "reset_time": "2026-12-03T07:10:47Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.6469,
                                    "reset_time": "2026-11-26T17:10:47Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {
                                    "id": "3p-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 1,
                                    "reset_time": "1970-01-01T00:00:00Z"
                                },
                                {
                                    "id": "3p-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 1,
                                    "reset_time": "1970-01-01T00:00:00Z"
                                }
                            ]
                        }
                    ]
                }
            }
        }"#;

        let report = parse_antigravity_quota(json, true);
        assert_eq!(report.status, QuotaStatus::Ok, "{report:?}");
        assert_eq!(report.windows.len(), 4);

        assert_eq!(report.windows[0].label, "Gemini models (5h)");
        assert_eq!(report.windows[0].short_label.as_deref(), Some("5h"));
        assert!(report.windows[0].model.is_none());
        assert!((report.windows[0].used_percent - 35.3).abs() < 1e-6);
        assert!(report.windows[0].resets_at.is_some());

        assert_eq!(report.windows[1].label, "Gemini models (weekly)");
        assert_eq!(report.windows[1].short_label.as_deref(), Some("wk"));
        assert!((report.windows[1].used_percent - 19.2).abs() < 1e-6);
        assert!(report.windows[1].resets_at.is_some());

        assert_eq!(report.windows[2].label, "Claude & GPT (5h)");
        assert!(report.windows[2].short_label.is_none());
        assert_eq!(report.windows[2].model.as_deref(), Some("claude-gpt"));
        assert!((report.windows[2].used_percent).abs() < 1e-6);
        assert!(
            report.windows[2].resets_at.is_none(),
            "epoch 0 means no reset timer started yet"
        );

        assert_eq!(report.windows[3].label, "Claude & GPT (weekly)");
        assert!(report.windows[3].short_label.is_none());
        assert!(report.windows[3].resets_at.is_none());
    }

    #[test]
    fn probe_antigravity_runs_agy_usage_json_and_handles_auth_and_error_states() {
        use std::os::unix::fs::PermissionsExt;

        let dir = crate::testing::TempDir::new("agy-usage");
        let script = dir.path().join("agy");
        fs::write(
            &script,
            concat!(
                "#!/bin/sh\n",
                "if [ \"$1\" != \"-p\" ] || [ \"$2\" != \"/usage\" ] || ",
                "[ \"$3\" != \"--output-format\" ] || [ \"$4\" != \"json\" ]; then exit 2; fi\n",
                "printf 'banner line\\n{\"status\":\"SUCCESS\",\"command\":{\"data\":{\"groups\":",
                "[{\"name\":\"Gemini Models\",\"buckets\":[{\"window\":\"5h\",",
                "\"remaining_fraction\":0.75,\"reset_time\":\"2026-11-26T18:00:00Z\"}]}]}}}\\n'\n",
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let report = probe_antigravity(dir.path().as_os_str());
        assert_eq!(report.status, QuotaStatus::Ok, "{report:?}");
        assert_eq!(report.windows.len(), 1);
        assert_eq!(report.windows[0].short_label.as_deref(), Some("5h"));
        assert!((report.windows[0].used_percent - 25.0).abs() < 1e-6);

        let unauth = parse_antigravity_quota(
            r#"{"status":"ERROR","error":{"message":"Not signed in: run agy login"}}"#,
            false,
        );
        assert_eq!(unauth.status, QuotaStatus::Unavailable);
        assert!(unauth.message.unwrap().contains("agy login"));

        let server_err =
            parse_antigravity_quota(r#"{"status":"ERROR","message":"backend down"}"#, false);
        assert_eq!(server_err.status, QuotaStatus::Error);
        assert_eq!(server_err.message.as_deref(), Some("backend down"));

        // A failed run that says nothing, or names a failed server, keeps the last numbers.
        let unreadable_fail = parse_antigravity_quota("", false);
        assert_eq!(unreadable_fail.status, QuotaStatus::Error);
        let signed_out_text = parse_antigravity_quota("Please log in with agy login\n", false);
        assert_eq!(signed_out_text.status, QuotaStatus::Unavailable);
        let silent = parse_antigravity_quota(r#"{"status":"ERROR"}"#, false);
        assert_eq!(silent.status, QuotaStatus::Error, "{silent:?}");
        let oauth_down = parse_antigravity_quota(
            r#"{"status":"ERROR","message":"OAuth server unavailable"}"#,
            false,
        );
        assert_eq!(oauth_down.status, QuotaStatus::Error, "{oauth_down:?}");
        let unreadable_ok = parse_antigravity_quota("not json", true);
        assert_eq!(unreadable_ok.status, QuotaStatus::Error);

        // JSONL stream with an init event before the usage reply and trailing warning text.
        let jsonl = concat!(
            r#"{"type":"init","session":"s1"}"#,
            "\n",
            r#"{"status":"SUCCESS","command":{"data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.5}]}]}}}"#,
            "\ntrailing cleanup note\n",
        );
        let from_jsonl = parse_antigravity_quota(jsonl, true);
        assert_eq!(from_jsonl.status, QuotaStatus::Ok);
        assert!((from_jsonl.windows[0].used_percent - 50.0).abs() < 1e-6);
    }

    #[test]
    fn probe_grok_talks_json_rpc_over_stdio_and_skips_noise_and_requests() {
        use std::os::unix::fs::PermissionsExt;

        let dir = crate::testing::TempDir::new("grok-agent-stdio");
        let script = dir.path().join("grok");
        fs::write(
            &script,
            concat!(
                "#!/bin/sh\n",
                "if [ \"$1\" != \"agent\" ] || [ \"$2\" != \"stdio\" ]; then exit 2; fi\n",
                "case \"$PWD\" in *postil-quota) ;; *) exit 3 ;; esac\n",
                // As the real Grok does: a billing request that arrives before the
                // `initialize` reply was written fails for want of a sign-in.
                "while IFS= read -r line; do\n",
                "  case \"$line\" in\n",
                "    *'\"method\":\"initialize\"'*)\n",
                "      if read -r -t 1 early; then\n",
                "        printf '{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{\"code\":-32603,",
                "\"message\":\"Internal error\",\"data\":\"no auth context\"}}\\n'\n",
                "      fi\n",
                "      printf '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1},\"error\":null}\\n'\n",
                "      printf '{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"fs/read_text_file\",\"params\":{}}\\n'\n",
                "      printf '%020000d\\n' 0\n",
                "      ;;\n",
                "    *'\"method\":\"_x.ai/billing\"'*)\n",
                "      printf '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"config\":",
                "{\"creditUsagePercent\":27.5,\"currentPeriod\":{\"type\":\"USAGE_PERIOD_TYPE_DAILY\",",
                "\"end\":\"2026-12-01T00:00:00Z\"}},\"subscription_tier\":\"SuperGrok\"}}\\n'\n",
                "      ;;\n",
                "  esac\n",
                "done\n",
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let report = probe_grok(dir.path().as_os_str());
        assert_eq!(report.status, QuotaStatus::Ok, "{report:?}");
        assert_eq!(report.plan.as_deref(), Some("SuperGrok"));
        assert_eq!(report.windows.len(), 1);
        assert_eq!(report.windows[0].label, "Daily window");
        assert!((report.windows[0].used_percent - 27.5).abs() < 1e-6);
    }

    #[test]
    fn probe_grok_handles_init_refusal_and_fast_exit() {
        use std::os::unix::fs::PermissionsExt;

        let dir = crate::testing::TempDir::new("grok-init-err");
        let script = dir.path().join("grok");
        fs::write(
            &script,
            "#!/bin/sh\nread -r _\nprintf '{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"message\":\"   \"}}\\n'\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let report = probe_grok(dir.path().as_os_str());
        assert_eq!(report.status, QuotaStatus::Error);
        assert_eq!(
            report.message.as_deref(),
            Some("grok agent stdio refused initialize")
        );

        // Immediate exit closes stdin before or during write (`BrokenPipe` safe): a failed
        // call, which keeps the last good numbers, not a missing quota source.
        fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
        let fast = probe_grok(dir.path().as_os_str());
        assert_eq!(fast.status, QuotaStatus::Error);
        assert_eq!(
            fast.message.as_deref(),
            Some("Grok did not return billing data")
        );
    }

    #[test]
    fn probe_grok_parses_v2_usage_json_and_auto_updates_when_outdated() {
        use std::os::unix::fs::PermissionsExt;

        // 1. Grok 2.x `grok usage --json` succeeds directly.
        let dir = crate::testing::TempDir::new("grok-v2-usage");
        let script = dir.path().join("grok");
        fs::write(
            &script,
            concat!(
                "#!/bin/sh\n",
                "if [ \"$1\" = \"usage\" ] && [ \"$2\" = \"--json\" ]; then\n",
                "  printf '{\"status\":\"ok\",\"plan\":\"Ultra\",\"period\":\"weekly\",",
                "\"usedPercent\":17.4,\"resetsAt\":\"2026-12-11T10:10:25Z\",",
                "\"payAsYouGo\":{\"mode\":\"unlimited\",\"usedCents\":0}}\\n'\n",
                "  exit 0\n",
                "fi\n",
                "exit 2\n",
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        let gate = Mutex::new(None);
        let report = probe_grok_with_gate(dir.path().as_os_str(), &gate);
        assert_eq!(report.status, QuotaStatus::Ok, "{report:?}");
        assert_eq!(report.plan.as_deref(), Some("Ultra"));
        assert_eq!(report.windows.len(), 1);
        assert_eq!(report.windows[0].label, "Weekly window");
        assert_eq!(report.windows[0].short_label.as_deref(), Some("wk"));
        assert!((report.windows[0].used_percent - 17.4).abs() < 1e-6);
        assert!(report.credits.as_ref().is_some_and(|c| c.unlimited));

        // 2. Outdated CLI returns METHOD_NOT_FOUND -> runs `grok update` -> re-probes -> succeeds.
        let dir2 = crate::testing::TempDir::new("grok-auto-update");
        let marker = dir2.path().join("updated");
        let script2 = dir2.path().join("grok");
        fs::write(
            &script2,
            format!(
                concat!(
                    "#!/bin/sh\n",
                    "if [ \"$1\" = \"update\" ]; then\n",
                    "  /usr/bin/touch {marker}\n",
                    "  exit 0\n",
                    "fi\n",
                    "if [ -f {marker} ] && [ \"$1\" = \"usage\" ] && [ \"$2\" = \"--json\" ]; then\n",
                    "  printf '{{\"status\":\"ok\",\"plan\":\"Ultra\",\"period\":\"weekly\",",
                    "\"usedPercent\":22.0}}\\n'\n",
                    "  exit 0\n",
                    "fi\n",
                    "if [ \"$1\" = \"agent\" ] && [ \"$2\" = \"stdio\" ]; then\n",
                    "  while IFS= read -r line; do\n",
                    "    case \"$line\" in\n",
                    "      *'\"method\":\"initialize\"'*)\n",
                    "        printf '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{}}}}\\n' ;;\n",
                    "      *'\"method\":\"_x.ai/billing\"'*)\n",
                    "        printf '{{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{{\"code\":-32601,",
                    "\"message\":\"Method not found\"}}}}\\n' ;;\n",
                    "    esac\n",
                    "  done\n",
                    "  exit 0\n",
                    "fi\n",
                    "exit 2\n",
                ),
                marker = marker.display(),
            ),
        )
        .unwrap();
        fs::set_permissions(&script2, fs::Permissions::from_mode(0o755)).unwrap();

        let gate2 = Mutex::new(None);
        let updated = probe_grok_with_gate(dir2.path().as_os_str(), &gate2);
        assert!(marker.exists(), "grok update was invoked automatically");
        assert_eq!(updated.status, QuotaStatus::Ok, "{updated:?}");
        assert!((updated.windows[0].used_percent - 22.0).abs() < 1e-6);
    }

    #[test]
    fn cached_max_used_percent_prefers_primary_windows_without_probing() {
        let poller = QuotaPoller::new(|name, _| match name {
            "Claude" => QuotaReport {
                status: QuotaStatus::Ok,
                plan: None,
                windows: vec![
                    QuotaWindow {
                        label: "5h".to_owned(),
                        short_label: Some("5h".to_owned()),
                        model: None,
                        used_percent: 62.0,
                        resets_at: None,
                        detail: None,
                    },
                    QuotaWindow {
                        label: "Opus".to_owned(),
                        short_label: None,
                        model: Some("opus".to_owned()),
                        used_percent: 95.0,
                        resets_at: None,
                        detail: None,
                    },
                ],
                credits: None,
                message: None,
                fetched_at: Some(1),
                retry_after: None,
            },
            "Codex" => QuotaReport {
                status: QuotaStatus::Ok,
                plan: None,
                windows: vec![QuotaWindow {
                    label: "Weekly".to_owned(),
                    short_label: Some("wk".to_owned()),
                    model: None,
                    used_percent: 84.0,
                    resets_at: None,
                    detail: None,
                }],
                credits: None,
                message: None,
                fetched_at: Some(1),
                retry_after: None,
            },
            _ => QuotaReport::unavailable("none"),
        });

        // Before any probe, cache is empty and does not trigger probes.
        assert!(
            poller
                .cached_max_used_percent(&["Claude", "Codex"])
                .is_none()
        );

        let _ = poller.query(&["Claude", "Codex"], OsStr::new(""), QuotaFetch::Refresh);
        poller.join_probes();

        // Primary window of Claude is 62% (ignoring 95% secondary model bucket); Codex is 84%.
        let (agent, pct) = poller
            .max_used_percent_at(&["Claude", "Codex"], 100)
            .expect("cached reports present");
        assert_eq!(agent, "Codex");
        assert!((pct - 84.0).abs() < 1e-6);

        let (claude_agent, claude_pct) = poller
            .max_used_percent_at(&["Claude"], 100)
            .expect("claude cached");
        assert_eq!(claude_agent, "Claude");
        assert!((claude_pct - 62.0).abs() < 1e-6);
    }

    #[test]
    fn the_quota_gate_skips_windows_that_reset_and_reports_too_old_to_trust() {
        let window = |label: &str, used_percent: f64, resets_at: Option<u64>| QuotaWindow {
            label: label.to_owned(),
            short_label: Some(label.to_owned()),
            model: None,
            used_percent,
            resets_at,
            detail: None,
        };
        let poller = QuotaPoller::new(move |_, _| QuotaReport {
            status: QuotaStatus::Ok,
            plan: None,
            windows: vec![window("5h", 92.0, Some(1_000)), window("wk", 40.0, None)],
            credits: None,
            message: None,
            fetched_at: Some(900),
            retry_after: None,
        });
        let _ = poller.query(&["Claude"], OsStr::new(""), QuotaFetch::Refresh);
        poller.join_probes();

        // Before the 5-hour window resets, it is the highest.
        let (_, pct) = poller.max_used_percent_at(&["Claude"], 999).unwrap();
        assert!((pct - 92.0).abs() < 1e-6, "{pct}");
        // Once it has reset its 92% is gone; the weekly window still holds.
        let (_, pct) = poller.max_used_percent_at(&["Claude"], 1_000).unwrap();
        assert!((pct - 40.0).abs() < 1e-6, "{pct}");
        // A report as old as the limit is still acted on; one older is not.
        let limit = GATE_MAX_AGE.as_secs();
        assert!(
            poller
                .max_used_percent_at(&["Claude"], 900 + limit)
                .is_some()
        );
        assert_eq!(poller.max_used_percent_at(&["Claude"], 901 + limit), None);
        // Fetched ten minutes "later" than now: the clock went back, and its age is unknown.
        assert_eq!(poller.max_used_percent_at(&["Claude"], 900 - 600), None);
        let skew = CLOCK_SKEW.as_secs();
        assert!(
            poller
                .max_used_percent_at(&["Claude"], 900 - skew)
                .is_some()
        );

        // The gate reads as of now: a reading just fetched counts.
        let fresh = QuotaPoller::new(|_, _| QuotaReport {
            status: QuotaStatus::Ok,
            plan: None,
            windows: vec![QuotaWindow {
                label: "wk".to_owned(),
                short_label: Some("wk".to_owned()),
                model: None,
                used_percent: 70.0,
                resets_at: None,
                detail: None,
            }],
            credits: None,
            message: None,
            fetched_at: Some(now_secs()),
            retry_after: None,
        });
        let _ = fresh.query(&["Codex"], OsStr::new(""), QuotaFetch::Refresh);
        fresh.join_probes();
        let (agent, pct) = fresh.cached_max_used_percent(&["Codex"]).unwrap();
        assert_eq!(agent, "Codex");
        assert!((pct - 70.0).abs() < 1e-6, "{pct}");
    }
}
