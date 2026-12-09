//! On-demand background probes for live provider account quotas and rate-limit windows.
//!
//! Each probe runs on a short-lived thread; every subprocess it starts has a hard timeout,
//! and its process group is killed once its output ends or at the timeout, matching
//! `agents::Scanner` (`run_timed`). Results are cached briefly in memory so reopening the Usage
//! dialog does not spam provider endpoints, and nothing runs while the dialog is closed. Secrets
//! (OAuth tokens) are piped to `/usr/bin/curl` over stdin (`--config -`), never passed in process
//! arguments.

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File};
use std::hash::BuildHasher;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
#[cfg(test)]
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;

use crate::acp::METHOD_NOT_FOUND;
use crate::agents;
use crate::usage::now_secs;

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

/// How long an in-flight `Loading` entry stays fresh before a later poll replaces its probe.
/// Three [`PROBE_TIMEOUT`]s (the Keychain read, the OAuth refresh and the usage fetch) plus 4 s
/// of margin. A Claude probe whose token needs a refresh can run longer than this (the
/// sign-in read again under the refresh lock, its write-back, a usage call before and after),
/// so a later poll may start a second probe beside it; the refresh lock in
/// `try_refresh_claude_credentials` keeps the two from spending one refresh token twice.
const LOADING_TIMEOUT: Duration = Duration::from_secs(3 * PROBE_TIMEOUT.as_secs() + 4);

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

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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

/// Claude Code's public OAuth 2.0 client id and token refresh endpoint.
const CLAUDE_OAUTH_CLIENT_ID: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
const CLAUDE_OAUTH_TOKEN_URL: &str = "https://platform.claude.com/v1/oauth/token";
const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const CLAUDE_KEYCHAIN_SERVICE: &str = "Claude Code-credentials";
/// Refresh proactively if the access token expires within this many seconds.
const TOKEN_EXPIRY_SKEW_SECS: u64 = 60;

/// Per-token cooldown after HTTP 429 from Claude's OAuth or usage endpoints so automatic polls,
/// ended-run refreshes, and repeated Refresh clicks cannot hammer the endpoint and extend the
/// rate-limit window. Stores only a keyed hash of the token (never the raw secret) so running
/// `claude` or `claude /login` in a terminal bypasses the cooldown immediately.
struct TokenRateLimitBackoff {
    hasher: RandomState,
    token_hash: Option<u64>,
    until: Option<Instant>,
    attempts: u32,
}

impl Default for TokenRateLimitBackoff {
    fn default() -> Self {
        Self {
            hasher: RandomState::new(),
            token_hash: None,
            until: None,
            attempts: 0,
        }
    }
}

impl TokenRateLimitBackoff {
    fn fingerprint(&self, token: &str) -> u64 {
        self.hasher.hash_one(token)
    }

    fn remaining(&self, token: &str, now: Instant) -> Option<Duration> {
        if self.token_hash != Some(self.fingerprint(token)) {
            return None;
        }
        self.until
            .and_then(|until| until.checked_duration_since(now))
            .filter(|wait| !wait.is_zero())
    }

    fn record_rate_limit(&mut self, token: &str, now: Instant) -> Duration {
        let fp = self.fingerprint(token);
        if self.token_hash == Some(fp) {
            self.attempts = self.attempts.saturating_add(1);
        } else {
            self.token_hash = Some(fp);
            self.attempts = 1;
        }
        let shift = self.attempts.saturating_sub(1).min(4);
        let secs = RATE_LIMIT_CACHE_TTL
            .as_secs()
            .saturating_mul(1_u64 << shift);
        let wait = Duration::from_secs(secs).min(RATE_LIMIT_MAX_BACKOFF);
        self.until = Some(now + wait);
        wait
    }

    fn clear(&mut self) {
        self.token_hash = None;
        self.until = None;
        self.attempts = 0;
    }
}

fn claude_refresh_backoff() -> &'static Mutex<TokenRateLimitBackoff> {
    static BACKOFF: OnceLock<Mutex<TokenRateLimitBackoff>> = OnceLock::new();
    BACKOFF.get_or_init(|| Mutex::new(TokenRateLimitBackoff::default()))
}

fn claude_usage_backoff() -> &'static Mutex<TokenRateLimitBackoff> {
    static BACKOFF: OnceLock<Mutex<TokenRateLimitBackoff>> = OnceLock::new();
    BACKOFF.get_or_init(|| Mutex::new(TokenRateLimitBackoff::default()))
}

fn clear_claude_backoffs() {
    lock(claude_refresh_backoff()).clear();
    lock(claude_usage_backoff()).clear();
}

fn format_claude_refresh_rate_limit(wait: Duration) -> String {
    let mins = wait.as_secs().div_ceil(60).max(1);
    format!(
        "Claude session refresh rate-limited (HTTP 429) — retrying in ~{mins} min, or run `claude` in a terminal to refresh"
    )
}

fn format_claude_usage_rate_limit(wait: Duration) -> String {
    let mins = wait.as_secs().div_ceil(60).max(1);
    format!("Claude usage endpoint rate-limited (HTTP 429) — retrying automatically in ~{mins} min")
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ClaudeCredentialSource {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Keychain {
        service: &'static str,
        account: Option<String>,
    },
    File(PathBuf),
    Env,
}

#[derive(Clone)]
struct ClaudeCredentials {
    access_token: String,
    refresh_token: Option<String>,
    expires_at_ms: Option<u64>,
    plan: Option<String>,
    raw_json: Value,
    source: ClaudeCredentialSource,
}

/// The tokens and the file they came from stay out of what `{:?}` writes: a failed
/// assertion or a log line would print them whole.
impl std::fmt::Debug for ClaudeCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeCredentials")
            .field("access_token", &"…")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "…"))
            .field("expires_at_ms", &self.expires_at_ms)
            .field("plan", &self.plan)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ClaudeTokenRefresh {
    access_token: String,
    refresh_token: Option<String>,
    expires_at_ms: Option<u64>,
}

/// As for [`ClaudeCredentials`]: the tokens stay out of `{:?}`.
impl std::fmt::Debug for ClaudeTokenRefresh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeTokenRefresh")
            .field("access_token", &"…")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "…"))
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

fn probe_claude() -> QuotaReport {
    let mut creds = match read_claude_credentials() {
        Ok(Some(mut creds)) => {
            take_up_unsaved_sign_in(&mut lock(unsaved_sign_in()), &mut creds, |creds| {
                persist_claude_credentials(creds).is_ok()
            });
            creds
        }
        Ok(None) => {
            clear_claude_backoffs();
            if std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|val| !val.is_empty()) {
                return QuotaReport::unavailable("API key mode — no subscription quota window");
            }
            return QuotaReport::unavailable(
                "Not signed in — run `claude /login` in a terminal to sign in",
            );
        }
        Err(message) => return QuotaReport::error(message),
    };

    let now = now_secs();
    let mut refreshed = false;
    if is_token_expired(creds.expires_at_ms, now) && creds.refresh_token.is_some() {
        match try_refresh_claude_credentials(&mut creds) {
            Ok(()) => refreshed = true,
            Err(outcome @ RefreshOutcome::ReauthRequired) => return outcome.into_report(),
            Err(RefreshOutcome::RateLimited {
                message,
                retry_after,
            }) => {
                // If the access token is already past its expiry timestamp, skip the usage
                // call so Refresh/ended-run polls don't spam CLAUDE_USAGE_URL with an expired
                // token or clobber the refresh backoff.
                if is_token_past_expiry(creds.expires_at_ms, now) {
                    return QuotaReport::rate_limited(message, retry_after);
                }
                // Within the proactive skew window the current access token may still work;
                // if it fails, preserve at least the refresh backoff.
                return match fetch_claude_usage_checked(&creds.access_token) {
                    Ok((200, body)) => {
                        clear_claude_backoffs();
                        parse_claude_quota(&body, creds.plan)
                    }
                    Ok((401, _)) => QuotaReport::rate_limited(message, retry_after),
                    Ok((status, _)) => {
                        preserve_retry_after(claude_usage_status_error(status), retry_after)
                    }
                    Err(err) => preserve_retry_after(*err, retry_after),
                };
            }
            Err(outcome @ RefreshOutcome::Transient(_)) => {
                // Fall through and try the current token anyway; if it also fails with 401,
                // surface the transient refresh error rather than falsely claiming reauth.
                return match fetch_claude_usage_checked(&creds.access_token) {
                    Ok((200, body)) => {
                        clear_claude_backoffs();
                        parse_claude_quota(&body, creds.plan)
                    }
                    Ok((401, _)) => outcome.into_report(),
                    Ok((status, _)) => claude_usage_status_error(status),
                    Err(err) => *err,
                };
            }
        }
    }

    match fetch_claude_usage_checked(&creds.access_token) {
        Ok((200, body)) => {
            clear_claude_backoffs();
            parse_claude_quota(&body, creds.plan)
        }
        Ok((401, _)) if !refreshed && creds.refresh_token.is_some() => {
            match try_refresh_claude_credentials(&mut creds) {
                Ok(()) => match fetch_claude_usage_checked(&creds.access_token) {
                    Ok((200, body)) => {
                        clear_claude_backoffs();
                        parse_claude_quota(&body, creds.plan)
                    }
                    Ok((401, _)) => RefreshOutcome::ReauthRequired.into_report(),
                    Ok((status, _)) => claude_usage_status_error(status),
                    Err(err) => *err,
                },
                Err(outcome) => outcome.into_report(),
            }
        }
        Ok((401, _)) => RefreshOutcome::ReauthRequired.into_report(),
        Ok((status, _)) => claude_usage_status_error(status),
        Err(err) => *err,
    }
}

fn preserve_retry_after(mut report: QuotaReport, min_retry_after: Duration) -> QuotaReport {
    if report.status == QuotaStatus::Error {
        report.retry_after = Some(
            report
                .retry_after
                .map_or(min_retry_after, |existing| existing.max(min_retry_after)),
        );
    }
    report
}

fn claude_usage_status_error(status: u16) -> QuotaReport {
    match status {
        403 => QuotaReport::unavailable(
            "Claude account cannot read usage (HTTP 403) — run `claude /login` in a terminal to re-authorize",
        ),
        429 => QuotaReport::rate_limited(
            format_claude_usage_rate_limit(RATE_LIMIT_CACHE_TTL),
            RATE_LIMIT_CACHE_TTL,
        ),
        other => QuotaReport::error(format!("Claude usage endpoint returned HTTP {other}")),
    }
}

/// Calls `fetch_claude_usage`, short-circuiting with a rate-limited `QuotaReport` if this
/// access token is already in a 429 cooldown, and recording any fresh HTTP 429 into
/// [`claude_usage_backoff`].
fn fetch_claude_usage_checked(token: &str) -> Result<(u16, String), Box<QuotaReport>> {
    if let Some(remaining) = lock(claude_usage_backoff()).remaining(token, Instant::now()) {
        return Err(Box::new(QuotaReport::rate_limited(
            format_claude_usage_rate_limit(remaining),
            remaining,
        )));
    }
    let (status, body) =
        fetch_claude_usage(token).map_err(|err| Box::new(QuotaReport::error(err)))?;
    if status == 429 {
        let wait = lock(claude_usage_backoff()).record_rate_limit(token, Instant::now());
        return Err(Box::new(QuotaReport::rate_limited(
            format_claude_usage_rate_limit(wait),
            wait,
        )));
    }
    Ok((status, body))
}

fn fetch_claude_usage(token: &str) -> Result<(u16, String), String> {
    let headers = [
        format!("Authorization: Bearer {token}"),
        "anthropic-beta: oauth-2025-04-20".to_owned(),
        "Accept: application/json".to_owned(),
    ];
    curl_json("GET", CLAUDE_USAGE_URL, &headers, None)
}

enum RefreshOutcome {
    ReauthRequired,
    RateLimited {
        message: String,
        retry_after: Duration,
    },
    Transient(String),
}

impl RefreshOutcome {
    fn into_report(self) -> QuotaReport {
        match self {
            Self::ReauthRequired => QuotaReport::unavailable(
                "Claude session expired — run `claude /login` in a terminal, then click Refresh",
            ),
            Self::RateLimited {
                message,
                retry_after,
            } => QuotaReport::rate_limited(message, retry_after),
            Self::Transient(message) => QuotaReport::error(message),
        }
    }
}

fn is_token_expired(expires_at_ms: Option<u64>, now_secs: u64) -> bool {
    let Some(expires_ms) = expires_at_ms else {
        return false;
    };
    let cutoff_ms = now_secs
        .saturating_add(TOKEN_EXPIRY_SKEW_SECS)
        .saturating_mul(1000);
    expires_ms <= cutoff_ms
}

fn is_token_past_expiry(expires_at_ms: Option<u64>, now_secs: u64) -> bool {
    let Some(expires_ms) = expires_at_ms else {
        return false;
    };
    expires_ms <= now_secs.saturating_mul(1000)
}

/// Refreshes `creds` with their refresh token, one refresh at a time in this process. The
/// server may rotate the refresh token, and the old one then fails: so, holding the lock, the
/// stored sign-in is read again first, and when someone has refreshed since `creds` were read
/// (another probe, or Claude Code itself) that sign-in is taken instead of spending the old token.
fn try_refresh_claude_credentials(creds: &mut ClaudeCredentials) -> Result<(), RefreshOutcome> {
    refresh_unless_refreshed(creds, read_claude_credentials, refresh_claude_credentials)
}

/// [`try_refresh_claude_credentials`] with the stored sign-in read by `read_stored` and the
/// refresh made by `refresh`.
///
/// A refresh refused as spent is checked against the store once more: Claude Code does not
/// take Postil's lock, and may have rotated the token while Postil's request was out, which
/// is no reason to tell the engineer to sign in again.
fn refresh_unless_refreshed(
    creds: &mut ClaudeCredentials,
    mut read_stored: impl FnMut() -> Result<Option<ClaudeCredentials>, String>,
    refresh: impl FnOnce(&mut ClaudeCredentials) -> Result<(), RefreshOutcome>,
) -> Result<(), RefreshOutcome> {
    static REFRESHING: Mutex<()> = Mutex::new(());
    let _one_at_a_time = lock(&REFRESHING);
    if let Ok(Some(stored)) = read_stored()
        && adopt_newer_sign_in(creds, stored, now_secs())
    {
        return Ok(());
    }
    match refresh(creds) {
        Err(RefreshOutcome::ReauthRequired)
            if read_stored()
                .ok()
                .flatten()
                .is_some_and(|stored| adopt_newer_sign_in(creds, stored, now_secs())) =>
        {
            Ok(())
        }
        result => result,
    }
}

/// Takes `stored` in place of `creds` when it is a different sign-in from the one `creds` hold
/// (another refresh token) and its access token has not expired at `now`. Returns whether it did.
fn adopt_newer_sign_in(creds: &mut ClaudeCredentials, stored: ClaudeCredentials, now: u64) -> bool {
    let newer = stored.refresh_token.is_some()
        && stored.refresh_token != creds.refresh_token
        && !is_token_expired(stored.expires_at_ms, now);
    if newer {
        *creds = stored;
    }
    newer
}

fn refresh_claude_credentials(creds: &mut ClaudeCredentials) -> Result<(), RefreshOutcome> {
    let Some(refresh_token) = creds.refresh_token.as_deref() else {
        return Err(RefreshOutcome::ReauthRequired);
    };
    if let Some(remaining) = lock(claude_refresh_backoff()).remaining(refresh_token, Instant::now())
    {
        return Err(RefreshOutcome::RateLimited {
            message: format_claude_refresh_rate_limit(remaining),
            retry_after: remaining,
        });
    }
    let payload = serde_json::json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
        "client_id": CLAUDE_OAUTH_CLIENT_ID,
    })
    .to_string();
    let headers = [
        "Content-Type: application/json".to_owned(),
        "Accept: application/json".to_owned(),
    ];
    let (status, body) = curl_json("POST", CLAUDE_OAUTH_TOKEN_URL, &headers, Some(&payload))
        .map_err(|err| {
            RefreshOutcome::Transient(format!("Could not refresh Claude session: {err}"))
        })?;
    match status {
        200 => {
            lock(claude_refresh_backoff()).clear();
            let refreshed = parse_claude_refresh_response(&body, now_secs()).ok_or_else(|| {
                RefreshOutcome::Transient(
                    "Could not refresh Claude session (unreadable OAuth reply)".to_owned(),
                )
            })?;
            let mut unsaved = lock(unsaved_sign_in());
            let replaced = stored_token(unsaved.as_ref(), creds);
            apply_claude_refresh(creds, &refreshed);
            // Written back so Claude Code and later probes share the rotated refresh token. The
            // old one is spent: when the write fails, the new sign-in is kept here until it is
            // saved, or the next probe would refresh with a token the server has revoked.
            *unsaved = persist_claude_credentials(creds)
                .is_err()
                .then(|| replaced.map(|replaced| (replaced, creds.clone())))
                .flatten();
            Ok(())
        }
        400 | 401 | 403 => {
            lock(claude_refresh_backoff()).clear();
            Err(RefreshOutcome::ReauthRequired)
        }
        429 => {
            let wait =
                lock(claude_refresh_backoff()).record_rate_limit(refresh_token, Instant::now());
            Err(RefreshOutcome::RateLimited {
                message: format_claude_refresh_rate_limit(wait),
                retry_after: wait,
            })
        }
        other => Err(RefreshOutcome::Transient(format!(
            "Could not refresh Claude session (HTTP {other}) — click Refresh to try again"
        ))),
    }
}

fn parse_claude_refresh_response(body: &str, now_secs: u64) -> Option<ClaudeTokenRefresh> {
    let json: Value = serde_json::from_str(body).ok()?;
    let access_token = json
        .get("access_token")
        .or_else(|| json.get("accessToken"))
        .and_then(Value::as_str)?
        .trim();
    if access_token.is_empty() {
        return None;
    }
    let refresh_token = json
        .get("refresh_token")
        .or_else(|| json.get("refreshToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let expires_at_ms = json
        .get("expires_in")
        .or_else(|| json.get("expiresIn"))
        .and_then(Value::as_u64)
        .map(|secs| now_secs.saturating_add(secs).saturating_mul(1000));
    Some(ClaudeTokenRefresh {
        access_token: access_token.to_owned(),
        refresh_token,
        expires_at_ms,
    })
}

/// Applies `refreshed` tokens to both the in-memory `creds` fields and its `raw_json` object,
/// preserving all unrelated fields (`scopes`, `subscriptionType`, `rateLimitTier`, etc.).
fn apply_claude_refresh(creds: &mut ClaudeCredentials, refreshed: &ClaudeTokenRefresh) {
    creds.access_token.clone_from(&refreshed.access_token);
    if let Some(refresh) = &refreshed.refresh_token {
        creds.refresh_token = Some(refresh.clone());
    }
    if let Some(expires_at_ms) = refreshed.expires_at_ms {
        creds.expires_at_ms = Some(expires_at_ms);
    }

    let target = if let Some(nested) = creds.raw_json.get_mut("claudeAiOauth") {
        nested
    } else {
        &mut creds.raw_json
    };
    if let Some(map) = target.as_object_mut() {
        let use_snake = !map.contains_key("accessToken") && map.contains_key("access_token");
        let access_key = if use_snake {
            "access_token"
        } else {
            "accessToken"
        };
        map.insert(
            access_key.to_owned(),
            Value::String(refreshed.access_token.clone()),
        );
        if let Some(refresh) = &refreshed.refresh_token {
            let refresh_key = if use_snake {
                "refresh_token"
            } else {
                "refreshToken"
            };
            map.insert(refresh_key.to_owned(), Value::String(refresh.clone()));
        }
        if let Some(expires_at_ms) = refreshed.expires_at_ms {
            let expires_key = if use_snake { "expires_at" } else { "expiresAt" };
            map.insert(expires_key.to_owned(), Value::from(expires_at_ms));
        }
    }
}

/// Writes `creds` back where they were read from, or says why it could not.
fn persist_claude_credentials(creds: &ClaudeCredentials) -> Result<(), String> {
    let serialized = serde_json::to_string(&creds.raw_json).map_err(|err| err.to_string())?;
    match &creds.source {
        ClaudeCredentialSource::Keychain { service, account } => {
            let resolved = account.clone().or_else(|| read_keychain_account(service));
            write_keychain_secret(service, resolved.as_deref(), &serialized)
        }
        ClaudeCredentialSource::File(path) => {
            write_credentials_file_atomic(path, &serialized).map_err(|err| err.to_string())
        }
        ClaudeCredentialSource::Env => Ok(()),
    }
}

/// A refreshed sign-in whose write-back failed, with the refresh token it replaced: see
/// [`take_up_unsaved_sign_in`].
fn unsaved_sign_in() -> &'static Mutex<Option<(String, ClaudeCredentials)>> {
    static UNSAVED: Mutex<Option<(String, ClaudeCredentials)>> = Mutex::new(None);
    &UNSAVED
}

/// The refresh token the store holds for `creds` about to be refreshed: their own, unless they
/// are the unsaved sign-in, taken up in place of what the store holds, which is then the token
/// that one replaced. Kept as the token a new unsaved sign-in replaced, so a second refresh
/// whose write fails too is still taken up ([`take_up_unsaved_sign_in`]).
fn stored_token(
    unsaved: Option<&(String, ClaudeCredentials)>,
    creds: &ClaudeCredentials,
) -> Option<String> {
    match unsaved {
        Some((replaced, held)) if held.refresh_token == creds.refresh_token => {
            Some(replaced.clone())
        }
        _ => creds.refresh_token.clone(),
    }
}

/// Takes the refreshed sign-in in `unsaved` in place of `creds`, read from the store, when the
/// store still holds the refresh token that refresh replaced, and tries to save it again;
/// `save` says whether it was saved. A store holding anything else (a new login, or Claude
/// Code's own refresh) is newer, and the unsaved sign-in is let go. Returns whether `creds`
/// were replaced.
fn take_up_unsaved_sign_in(
    unsaved: &mut Option<(String, ClaudeCredentials)>,
    creds: &mut ClaudeCredentials,
    save: impl FnOnce(&ClaudeCredentials) -> bool,
) -> bool {
    let Some((replaced, refreshed)) = unsaved.take() else {
        return false;
    };
    if creds.refresh_token.as_deref() != Some(replaced.as_str()) {
        return false;
    }
    *creds = refreshed;
    if !save(creds) {
        *unsaved = Some((replaced, creds.clone()));
    }
    true
}

/// Writes `contents` to `path` atomically, as [`crate::files::write_private_atomically`]
/// does: a link (into a dotfiles repository, say) stays one and its target gets the new tokens,
/// the file keeps its mode or is the owner's alone when new, and the rename is synced, so a
/// power loss does not bring back a refresh token the server has spent.
fn write_credentials_file_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    crate::files::write_private_atomically(path, contents.as_bytes())
}

/// Claude Code's OAuth token and plan, from the Keychain, its credentials file, or
/// `CLAUDE_CODE_OAUTH_TOKEN`. `Ok(None)` means not signed in; an error means the file exists
/// but cannot be read, or none holds a sign-in and the Keychain could not be read.
fn read_claude_credentials() -> Result<Option<ClaudeCredentials>, String> {
    // A Keychain that could not be read is not a sign-out: the file and the environment are
    // tried, and when neither holds a sign-in the probe fails rather than saying "Not signed
    // in", so the last good numbers stay.
    let keychain = read_keychain_secret(CLAUDE_KEYCHAIN_SERVICE);
    if let Ok(Some(raw)) = &keychain
        && let Some(parsed) = parse_claude_credentials(
            raw,
            ClaudeCredentialSource::Keychain {
                service: CLAUDE_KEYCHAIN_SERVICE,
                // Fetched lazily in `persist_claude_credentials` only when a token is refreshed.
                account: None,
            },
        )
    {
        return Ok(Some(parsed));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let path = PathBuf::from(home).join(".claude/.credentials.json");
        if let Some(parsed) = read_credentials_file(&path)?
            .and_then(|raw| parse_claude_credentials(&raw, ClaudeCredentialSource::File(path)))
        {
            return Ok(Some(parsed));
        }
    }
    if let Some(env_token) = std::env::var("CLAUDE_CODE_OAUTH_TOKEN")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
    {
        return Ok(Some(ClaudeCredentials {
            access_token: env_token,
            refresh_token: None,
            expires_at_ms: None,
            plan: None,
            raw_json: Value::Null,
            source: ClaudeCredentialSource::Env,
        }));
    }
    match keychain {
        Err(why) => Err(format!("Claude's sign-in could not be read: {why}")),
        Ok(_) => Ok(None),
    }
}

/// Largest credentials file read, in bytes. Arbitrary: the files hold a few tokens as JSON,
/// under 2 KiB, and 64 KiB leaves room for growth while a stray huge file is refused rather
/// than read into memory.
const MAX_CREDENTIALS_BYTES: u64 = 64 * 1024;

/// Reads the credentials file at `path`, or `Ok(None)` when it does not exist. Refuses
/// anything but a regular file of at most [`MAX_CREDENTIALS_BYTES`], so a FIFO or a huge file
/// can neither block the probe nor fill memory.
fn read_credentials_file(path: &Path) -> Result<Option<String>, String> {
    let shown = path.display();
    let check = |metadata: &fs::Metadata| {
        if !metadata.is_file() {
            return Err(format!("{shown} is not a regular file"));
        }
        if metadata.len() > MAX_CREDENTIALS_BYTES {
            return Err(format!(
                "{shown} is larger than {MAX_CREDENTIALS_BYTES} bytes"
            ));
        }
        Ok(())
    };

    // `metadata` does not open the file, so a FIFO is refused before `open` could wait on it
    // for a writer. A FIFO swapped in between the two calls would still block `open`; that
    // takes someone rewriting the user's own home directory during the probe.
    match fs::metadata(path) {
        Ok(metadata) => check(&metadata)?,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot read {shown}: {error}")),
    }
    let file = File::open(path).map_err(|error| format!("cannot read {shown}: {error}"))?;
    // Check what was opened too, in case the path changed after `metadata`.
    check(
        &file
            .metadata()
            .map_err(|error| format!("cannot read {shown}: {error}"))?,
    )?;

    let mut raw = String::new();
    file.take(MAX_CREDENTIALS_BYTES + 1)
        .read_to_string(&mut raw)
        .map_err(|error| format!("cannot read {shown}: {error}"))?;
    if raw.len() as u64 > MAX_CREDENTIALS_BYTES {
        return Err(format!(
            "{shown} is larger than {MAX_CREDENTIALS_BYTES} bytes"
        ));
    }
    Ok(Some(raw))
}

fn parse_claude_credentials(
    raw: &str,
    source: ClaudeCredentialSource,
) -> Option<ClaudeCredentials> {
    let trimmed = raw.trim();
    let decoded = if trimmed.starts_with('{') {
        None
    } else {
        decode_hex_utf8(trimmed)
    };
    let text = decoded.as_deref().unwrap_or(trimmed);
    let value: Value = serde_json::from_str(text).ok()?;
    let oauth = value.get("claudeAiOauth").unwrap_or(&value);
    let token = oauth
        .get("accessToken")
        .or_else(|| oauth.get("access_token"))
        .and_then(Value::as_str)?
        .trim();
    if token.is_empty() {
        return None;
    }
    let refresh_token = oauth
        .get("refreshToken")
        .or_else(|| oauth.get("refresh_token"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let expires_at_ms = oauth
        .get("expiresAt")
        .or_else(|| oauth.get("expires_at"))
        .and_then(Value::as_u64);
    let plan = oauth
        .get("subscriptionType")
        .or_else(|| oauth.get("subscription_type"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(title_case);
    Some(ClaudeCredentials {
        access_token: token.to_owned(),
        refresh_token,
        expires_at_ms,
        plan,
        raw_json: value,
        source,
    })
}

/// Decodes a hex-encoded UTF-8 string, as macOS `security find-generic-password -w` prints
/// when a Keychain item contains newlines or non-ASCII bytes.
fn decode_hex_utf8(hex: &str) -> Option<String> {
    let hex = hex.strip_prefix("0x").unwrap_or(hex);
    let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
    if pairs.is_empty() || !remainder.is_empty() {
        return None;
    }
    let mut bytes = Vec::with_capacity(pairs.len());
    for &[hi, lo] in pairs {
        bytes.push((hex_nibble(hi)? << 4) | hex_nibble(lo)?);
    }
    String::from_utf8(bytes).ok()
}

fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_claude_quota(body: &str, plan: Option<String>) -> QuotaReport {
    let Ok(json) = serde_json::from_str::<Value>(body) else {
        return QuotaReport::error("unreadable reply from Claude usage endpoint");
    };
    let mut windows = Vec::new();
    let specs: [(&str, &str, Option<&str>, Option<&str>); 5] = [
        ("five_hour", "5-hour session", Some("5h"), None),
        ("seven_day", "7-day all models", Some("wk"), None),
        ("seven_day_sonnet", "7-day Sonnet", None, Some("sonnet")),
        ("seven_day_opus", "7-day Opus", None, Some("opus")),
        ("seven_day_oauth_apps", "7-day OAuth apps", None, None),
    ];
    for (key, label, short_label, model) in specs {
        let Some(bucket) = json.get(key).filter(|val| val.is_object()) else {
            continue;
        };
        let Some(utilization) = bucket.get("utilization").and_then(Value::as_f64) else {
            continue;
        };
        let resets_at = bucket
            .get("resets_at")
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_secs);
        windows.push(QuotaWindow {
            label: label.to_owned(),
            short_label: short_label.map(str::to_owned),
            model: model.map(str::to_owned),
            used_percent: clamp_percent(utilization),
            resets_at,
            detail: None,
        });
    }

    let credits = json
        .get("extra_usage")
        .filter(|extra| {
            extra
                .get("is_enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false)
        })
        .map(|extra| {
            let used = extra
                .get("used_credits")
                .and_then(Value::as_f64)
                .map(|cents| cents / 100.0);
            let limit = extra
                .get("monthly_limit")
                .and_then(Value::as_f64)
                .map(|cents| cents / 100.0);
            CreditInfo {
                label: "Extra usage".to_owned(),
                used,
                limit,
                remaining: match (used, limit) {
                    (Some(u), Some(l)) => Some((l - u).max(0.0)),
                    _ => None,
                },
                currency: Some("USD".to_owned()),
                unlimited: limit.is_none(),
            }
        });

    if windows.is_empty() && credits.is_none() {
        return QuotaReport::unavailable("Claude reported no active quota windows");
    }
    QuotaReport {
        status: QuotaStatus::Ok,
        plan,
        windows,
        credits,
        message: None,
        fetched_at: Some(now_secs()),
        retry_after: None,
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
    agents::kill_group(child.id());
    drop(child.kill());
    drop(child.wait());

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
    QuotaReport {
        status: QuotaStatus::Ok,
        plan,
        windows,
        credits,
        message: None,
        fetched_at: Some(now_secs()),
        retry_after: None,
    }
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
            .env("PATH", search_path)
            .stdin(Stdio::null()),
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
    QuotaReport {
        status: QuotaStatus::Ok,
        plan: None,
        windows,
        credits: None,
        message: None,
        fetched_at: Some(now_secs()),
        retry_after: None,
    }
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

fn probe_grok(search_path: &OsStr) -> QuotaReport {
    let Some(program) = agents::find_program("grok", search_path) else {
        return QuotaReport::unavailable("Grok CLI not found on PATH");
    };
    let cwd = std::env::temp_dir().join("postil-quota");
    if let Err(error) = fs::create_dir_all(&cwd) {
        return QuotaReport::error(format!("cannot make the folder {}: {error}", cwd.display()));
    }
    let mut child = match Command::new(&program)
        .args(["agent", "stdio"])
        .current_dir(&cwd)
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
    agents::kill_group(child.id());
    drop(child.kill());
    drop(child.wait());

    let has_api_key = std::env::var_os("XAI_API_KEY").is_some_and(|val| !val.is_empty());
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
    QuotaReport {
        status: QuotaStatus::Ok,
        plan,
        windows,
        credits,
        message: None,
        fetched_at: Some(now_secs()),
        retry_after: None,
    }
}

fn grok_period_labels(period_type: Option<&str>) -> (&'static str, &'static str) {
    match period_type {
        Some("USAGE_PERIOD_TYPE_DAILY") => ("Daily window", "1d"),
        Some("USAGE_PERIOD_TYPE_WEEKLY") => ("Weekly window", "wk"),
        Some("USAGE_PERIOD_TYPE_MONTHLY") => ("Monthly window", "mo"),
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

/// `security`'s exit status when the Keychain has no such item (`errSecItemNotFound`).
#[cfg(target_os = "macos")]
const KEYCHAIN_ITEM_NOT_FOUND: i32 = 44;

/// Reads a generic password secret from the macOS Keychain, bounded by [`PROBE_TIMEOUT`]:
/// `None` when there is no such item (or it is empty), an error when the Keychain could not be
/// read, as when it is locked and its prompt waits, or the engineer denied the read.
#[cfg(target_os = "macos")]
fn read_keychain_secret(service: &str) -> Result<Option<String>, String> {
    let output = run_timed_keeping_stderr(
        Command::new("/usr/bin/security")
            .args(["find-generic-password", "-s", service, "-w"])
            .stdin(Stdio::null()),
        None,
        PROBE_TIMEOUT,
    )?;
    keychain_secret(&output)
}

/// What `security find-generic-password -w` printed, read as [`read_keychain_secret`] says.
#[cfg(target_os = "macos")]
fn keychain_secret(output: &Output) -> Result<Option<String>, String> {
    if output.status.code() == Some(KEYCHAIN_ITEM_NOT_FOUND) {
        return Ok(None);
    }
    if !output.status.success() {
        let why = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "the Keychain could not be read ({}): {}",
            output.status,
            why.trim()
        ));
    }
    let secret = String::from_utf8(output.stdout.clone())
        .map_err(|_| "the Keychain item is not UTF-8".to_owned())?;
    let trimmed = secret.trim();
    Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
}

#[cfg(not(target_os = "macos"))]
fn read_keychain_secret(_service: &str) -> Result<Option<String>, String> {
    Ok(None)
}

/// Reads the account attribute (`"acct"<blob>="..."`) of a generic password item in macOS
/// Keychain so an update targets the exact existing entry.
#[cfg(target_os = "macos")]
fn read_keychain_account(service: &str) -> Option<String> {
    let output = run_timed(
        Command::new("/usr/bin/security")
            .args(["find-generic-password", "-s", service])
            .stdin(Stdio::null()),
        None,
        PROBE_TIMEOUT,
    )
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    parse_keychain_account(&stdout)
}

#[cfg(not(target_os = "macos"))]
fn read_keychain_account(_service: &str) -> Option<String> {
    None
}

fn parse_keychain_account(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix(r#""acct"<blob>=""#) else {
            continue;
        };
        let account = rest.strip_suffix('"')?.trim();
        if !account.is_empty() {
            return Some(account.to_owned());
        }
    }
    None
}

/// Updates a generic password secret in macOS Keychain via `security -i` over stdin so the
/// token payload never appears in process arguments.
#[cfg(target_os = "macos")]
fn write_keychain_secret(service: &str, account: Option<&str>, secret: &str) -> Result<(), String> {
    let fallback_user = std::env::var("USER").unwrap_or_default();
    let acct = account.unwrap_or(fallback_user.as_str());
    let mut cmd = format!("add-generic-password -U -s {}", curl_quote(service));
    if !acct.is_empty() {
        cmd.push_str(&format!(" -a {}", curl_quote(acct)));
    }
    cmd.push_str(&format!(" -w {}\n", curl_quote(secret)));
    let output = run_timed_keeping_stderr(
        Command::new("/usr/bin/security")
            .arg("-i")
            .stdin(Stdio::piped()),
        Some(cmd.as_bytes()),
        PROBE_TIMEOUT,
    )?;
    keychain_written(&output)
}

/// Whether `security -i`, as `output` says, wrote the item. It exits 0 when a command in it
/// failed: what it printed to stderr says so.
#[cfg(target_os = "macos")]
fn keychain_written(output: &Output) -> Result<(), String> {
    let why = String::from_utf8_lossy(&output.stderr);
    if output.status.success() && why.trim().is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the Keychain could not be written ({}): {}",
            output.status,
            why.trim()
        ))
    }
}

#[cfg(not(target_os = "macos"))]
fn write_keychain_secret(
    _service: &str,
    _account: Option<&str>,
    _secret: &str,
) -> Result<(), String> {
    Ok(())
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
        Command::new("/usr/bin/curl")
            .args([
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
            ])
            .stdin(Stdio::piped()),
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
const MAX_PROBE_STDOUT_BYTES: u64 = 256 * 1024;

/// Maximum bytes kept of what `security` prints to stderr: why it failed, in a line or two.
const MAX_KEPT_STDERR_BYTES: u64 = 16 * 1024;

/// Runs `cmd` in its own process group with optional stdin bytes and a hard `timeout`,
/// killing the entire process group if the timeout elapses. The error says which step
/// failed: starting the program, writing its stdin, or waiting for it. Its stderr is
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
    use std::io::Read;
    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .process_group(0)
        .stdout(Stdio::piped())
        .stderr(if keep_stderr {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .spawn()
        .map_err(|error| format!("cannot start {program}: {error}"))?;
    let pid = child.id();
    if let (Some(bytes), Some(mut stdin)) = (stdin_bytes, child.stdin.take())
        && let Err(error) = stdin.write_all(bytes)
    {
        agents::kill_group(pid);
        drop(child.wait());
        return Err(format!("cannot write to {program}: {error}"));
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    let waiter = std::thread::Builder::new()
        .name("quota-wait".to_owned())
        .spawn(move || {
            // Read beside stdout, so that neither pipe fills while the other is read; what is
            // past the cap is read and dropped, so the child never blocks on it.
            let stderr_reader = child.stderr.take().map(|err| {
                std::thread::spawn(move || {
                    let mut kept = Vec::new();
                    let mut err = err;
                    drop(
                        (&mut err)
                            .take(MAX_KEPT_STDERR_BYTES)
                            .read_to_end(&mut kept),
                    );
                    drop(std::io::copy(&mut err, &mut std::io::sink()));
                    kept
                })
            });
            let mut stdout = Vec::new();
            let read_result = child.stdout.take().map_or(Ok(0), |out| {
                out.take(MAX_PROBE_STDOUT_BYTES).read_to_end(&mut stdout)
            });
            // What it left running in its group goes too, before it is reaped (so its pid, the
            // group's id, cannot have been reused). A helper that holds the output open is only
            // reached at the timeout.
            agents::kill_group(pid);
            let stderr = stderr_reader
                .and_then(|reader| reader.join().ok())
                .unwrap_or_default();
            let result = read_result.and_then(|_| {
                child.wait().map(|status| Output {
                    status,
                    stdout,
                    stderr,
                })
            });
            drop(sender.send(result));
        });
    if let Err(error) = waiter {
        agents::kill_group(pid);
        return Err(format!(
            "cannot start a thread to wait for {program}: {error}"
        ));
    }
    let Ok(output) = receiver.recv_timeout(timeout) else {
        agents::kill_group(pid);
        return Err(format!("{program} timed out after {timeout:?}"));
    };
    output.map_err(|error| format!("cannot read from {program}: {error}"))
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

/// Parses an RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS(.frac)?(Z|[+-]HH:MM)`) into Unix
/// seconds. Returns `None` on invalid input or dates before 1970-01-01.
pub(crate) fn parse_rfc3339_secs(input: &str) -> Option<u64> {
    let bytes = input.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't')
    {
        return None;
    }
    let year: i64 = input.get(0..4)?.parse().ok()?;
    let month: u32 = input.get(5..7)?.parse().ok()?;
    let day: u32 = input.get(8..10)?.parse().ok()?;
    let hour: u32 = input.get(11..13)?.parse().ok()?;
    let minute: u32 = input.get(14..16)?.parse().ok()?;
    let second: u32 = input.get(17..19)?.parse().ok()?;
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    if !(1..=12).contains(&month)
        || day < 1
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut rest = input.get(19..)?;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        rest = &after_dot[digits..];
    }
    let offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else if rest.len() == 6 && rest.as_bytes()[3] == b':' {
        let sign: i64 = match rest.as_bytes()[0] {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let off_h: i64 = rest.get(1..3)?.parse().ok()?;
        let off_m: i64 = rest.get(4..6)?.parse().ok()?;
        if off_h > 23 || off_m > 59 {
            return None;
        }
        sign * (off_h * 3600 + off_m * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
        - offset_secs;
    u64::try_from(secs).ok()
}

/// The number of days in `month` (1 to 12) of `year` in the Gregorian calendar.
fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 for a Gregorian civil date (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let mp = i64::from(month) + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_parses_utc_fractional_and_offsets() {
        assert_eq!(parse_rfc3339_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_secs("2026-11-25T12:30:45Z"),
            Some(1_795_609_845)
        );
        assert_eq!(
            parse_rfc3339_secs("2026-11-25T14:30:45.123456+02:00"),
            Some(1_795_609_845)
        );
        assert_eq!(parse_rfc3339_secs("not-a-timestamp"), None);
    }

    /// Formats Unix seconds `secs`, shown at UTC offset `offset_mins`, as RFC 3339. Finds the
    /// date by searching with `days_from_civil`, so it shares no calendar code with the
    /// parser's `days_in_month`.
    fn format_rfc3339(secs: i64, offset_mins: i64, fraction: bool) -> String {
        let local = secs + offset_mins * 60;
        let days = local.div_euclid(86_400);
        let time = local.rem_euclid(86_400);
        let mut year = 1969;
        while days_from_civil(year + 1, 1, 1) <= days {
            year += 1;
        }
        let mut month = 1;
        while month < 12 && days_from_civil(year, month + 1, 1) <= days {
            month += 1;
        }
        let day = days - days_from_civil(year, month, 1) + 1;
        let (hour, minute, second) = (time / 3600, time / 60 % 60, time % 60);
        let sign = if offset_mins < 0 { '-' } else { '+' };
        let (off_h, off_m) = (offset_mins.abs() / 60, offset_mins.abs() % 60);
        let frac = if fraction { ".250" } else { "" };
        format!(
            "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{frac}\
             {sign}{off_h:02}:{off_m:02}"
        )
    }

    #[test]
    fn rfc3339_round_trips_a_spread_of_timestamps() {
        // A fixed linear congruential generator (Knuth's MMIX constants), so the spread is
        // the same on every run.
        let mut state: u64 = 0x5eed;
        let mut next = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state >> 33
        };
        // 2100-01-01T00:00:00Z: past any reset time a provider reports today.
        let end = 4_102_444_800_u64;
        for case in 0..2_000 {
            let secs = i64::try_from(next() % end).unwrap();
            let offset_mins = i64::try_from(next() % (2 * 14 * 60 + 1)).unwrap() - 14 * 60;
            let offset_mins = if secs + offset_mins * 60 < 0 {
                0
            } else {
                offset_mins
            };
            let text = format_rfc3339(secs, offset_mins, case % 2 == 0);
            assert_eq!(
                parse_rfc3339_secs(&text),
                Some(u64::try_from(secs).unwrap()),
                "{text}"
            );
        }
    }

    #[test]
    fn rfc3339_rejects_a_day_past_the_end_of_its_month() {
        assert_eq!(parse_rfc3339_secs("2026-02-31T00:00:00Z"), None);
        // Every month end from 1970 to 2100, so leap years (2000, 2028) and century
        // non-leap years (2100) are covered.
        for year in 1970..2101 {
            for month in 1..=12 {
                let (next_year, next_month) = if month == 12 {
                    (year + 1, 1)
                } else {
                    (year, month + 1)
                };
                let length =
                    days_from_civil(next_year, next_month, 1) - days_from_civil(year, month, 1);
                let last = format!("{year:04}-{month:02}-{length:02}T00:00:00Z");
                let past = format!("{year:04}-{month:02}-{:02}T00:00:00Z", length + 1);
                assert!(parse_rfc3339_secs(&last).is_some(), "{last}");
                assert_eq!(parse_rfc3339_secs(&past), None, "{past}");
            }
        }
    }

    #[test]
    fn parses_claude_usage_payload_with_model_windows_and_extra_usage() {
        let body = r#"{
            "five_hour": { "utilization": 62.4, "resets_at": "2026-11-25T15:00:00Z" },
            "seven_day": { "utilization": 31.0, "resets_at": "2026-11-30T00:00:00Z" },
            "seven_day_opus": { "utilization": 14.5, "resets_at": "2026-11-30T00:00:00Z" },
            "extra_usage": { "is_enabled": true, "used_credits": 420, "monthly_limit": 5000 }
        }"#;
        let report = parse_claude_quota(body, Some("Max".to_owned()));
        assert_eq!(report.status, QuotaStatus::Ok);
        assert_eq!(report.plan.as_deref(), Some("Max"));
        assert_eq!(report.windows.len(), 3);
        assert_eq!(report.windows[0].label, "5-hour session");
        assert!((report.windows[0].used_percent - 62.4).abs() < 1e-6);
        assert_eq!(report.windows[2].model.as_deref(), Some("opus"));
        let credits = report.credits.unwrap();
        assert!((credits.used.unwrap() - 4.20).abs() < 1e-6);
        assert!((credits.limit.unwrap() - 50.0).abs() < 1e-6);
    }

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
    fn a_refresh_is_made_only_when_nobody_refreshed_since_and_says_how_it_failed() {
        let creds = |refresh: &str, access: &str, expires_at_ms: u64| ClaudeCredentials {
            access_token: access.to_owned(),
            refresh_token: Some(refresh.to_owned()),
            expires_at_ms: Some(expires_at_ms),
            plan: None,
            raw_json: Value::Null,
            source: ClaudeCredentialSource::File(PathBuf::from("/nowhere")),
        };
        let later_ms = (now_secs() + 3_600) * 1000;
        let refreshed = |held: &mut ClaudeCredentials| {
            held.access_token = "at-refreshed".to_owned();
            Ok(())
        };

        // Someone refreshed since: their sign-in is taken, and the old token is not spent.
        let mut held = creds("rt-old", "at-old", 0);
        let stored = creds("rt-new", "at-new", later_ms);
        let result = refresh_unless_refreshed(
            &mut held,
            || Ok(Some(stored.clone())),
            |_| panic!("the old refresh token is spent"),
        );
        assert!(result.is_ok());
        assert_eq!(held.access_token, "at-new");

        // Nobody did, or the stored sign-in cannot be read: the refresh is made.
        for stored in [
            Ok(Some(creds("rt-old", "at-old", 0))),
            Ok(None),
            Err("locked".to_owned()),
        ] {
            let mut held = creds("rt-old", "at-old", 0);
            assert!(refresh_unless_refreshed(&mut held, || stored.clone(), refreshed).is_ok());
            assert_eq!(held.access_token, "at-refreshed");
        }

        // A refresh that fails says why.
        let mut held = creds("rt-old", "at-old", 0);
        let failed = refresh_unless_refreshed(
            &mut held,
            || Ok(None),
            |_| Err(RefreshOutcome::ReauthRequired),
        );
        assert!(matches!(failed, Err(RefreshOutcome::ReauthRequired)));

        // Refused because Claude Code rotated the token meanwhile: its sign-in is taken.
        let mut held = creds("rt-old", "at-old", 0);
        let mut reads = 0;
        let result = refresh_unless_refreshed(
            &mut held,
            || {
                reads += 1;
                Ok(Some(if reads == 1 {
                    creds("rt-old", "at-old", 0)
                } else {
                    creds("rt-rotated", "at-rotated", later_ms)
                }))
            },
            |_| Err(RefreshOutcome::ReauthRequired),
        );
        assert!(result.is_ok());
        assert_eq!(held.access_token, "at-rotated");
    }

    #[test]
    fn a_refreshed_sign_in_that_was_not_saved_is_used_until_it_is() {
        let creds = |refresh: &str, access: &str| ClaudeCredentials {
            access_token: access.to_owned(),
            refresh_token: Some(refresh.to_owned()),
            expires_at_ms: None,
            plan: None,
            raw_json: Value::Null,
            source: ClaudeCredentialSource::File(PathBuf::from("/nowhere")),
        };
        let unsaved = || Some(("rt-spent".to_owned(), creds("rt-rotated", "at-rotated")));

        // Nothing kept: the stored sign-in is used, and no save is tried.
        let mut held = creds("rt-spent", "at-old");
        assert!(!take_up_unsaved_sign_in(&mut None, &mut held, |_| panic!(
            "saved"
        )));
        assert_eq!(held.access_token, "at-old");

        // The store still holds the spent token: the kept sign-in replaces it and is saved.
        let mut slot = unsaved();
        let mut held = creds("rt-spent", "at-old");
        assert!(take_up_unsaved_sign_in(&mut slot, &mut held, |c| {
            c.access_token == "at-rotated"
        }));
        assert_eq!(held.access_token, "at-rotated");
        assert!(slot.is_none());

        // Saving fails again: it is kept for the next probe.
        let mut slot = unsaved();
        let mut held = creds("rt-spent", "at-old");
        assert!(take_up_unsaved_sign_in(&mut slot, &mut held, |_| false));
        assert_eq!(held.access_token, "at-rotated");
        assert_eq!(
            slot.map(|(replaced, _)| replaced).as_deref(),
            Some("rt-spent")
        );

        // The store holds another sign-in (a new login): that is newer, and the kept one goes.
        let mut slot = unsaved();
        let mut held = creds("rt-login", "at-login");
        assert!(!take_up_unsaved_sign_in(&mut slot, &mut held, |_| panic!(
            "saved"
        )));
        assert_eq!(held.access_token, "at-login");
        assert!(slot.is_none());
    }

    #[test]
    fn a_second_refresh_of_an_unsaved_sign_in_is_kept_for_the_token_the_store_still_holds() {
        let creds = |refresh: &str| ClaudeCredentials {
            access_token: format!("at-{refresh}"),
            refresh_token: Some(refresh.to_owned()),
            expires_at_ms: None,
            plan: None,
            raw_json: Value::Null,
            source: ClaudeCredentialSource::File(PathBuf::from("/nowhere")),
        };
        // The store holds rt0; rt1 replaced it and was not saved.
        let slot = ("rt0".to_owned(), creds("rt1"));
        // Taken up, rt1 is refreshed again: the store still holds rt0, not rt1.
        assert_eq!(
            stored_token(Some(&slot), &creds("rt1")).as_deref(),
            Some("rt0")
        );
        // A sign-in read from the store replaces its own token.
        assert_eq!(
            stored_token(Some(&slot), &creds("rt0")).as_deref(),
            Some("rt0")
        );
        assert_eq!(stored_token(None, &creds("rt5")).as_deref(), Some("rt5"));

        // So the next probe, reading rt0 from the store, takes up rt2.
        let mut slot = Some(("rt0".to_owned(), creds("rt2")));
        let mut held = creds("rt0");
        assert!(take_up_unsaved_sign_in(&mut slot, &mut held, |_| true));
        assert_eq!(held.access_token, "at-rt2");
    }

    #[test]
    fn a_refresh_takes_a_sign_in_someone_else_refreshed_instead_of_spending_the_old_token() {
        let creds =
            |refresh: Option<&str>, access: &str, expires_at_ms: Option<u64>| ClaudeCredentials {
                access_token: access.to_owned(),
                refresh_token: refresh.map(str::to_owned),
                expires_at_ms,
                plan: None,
                raw_json: Value::Null,
                source: ClaudeCredentialSource::File(PathBuf::from("/nowhere")),
            };
        let now = 1_000_000;
        let later_ms = Some((now + 3_600) * 1000);
        let past_ms = Some((now - 10) * 1000);

        let mut held = creds(Some("rt-old"), "at-old", past_ms);
        assert!(adopt_newer_sign_in(
            &mut held,
            creds(Some("rt-new"), "at-new", later_ms),
            now
        ));
        assert_eq!(held.access_token, "at-new");

        // The same refresh token: nobody refreshed, so the refresh goes ahead.
        let mut held = creds(Some("rt-old"), "at-old", past_ms);
        assert!(!adopt_newer_sign_in(
            &mut held,
            creds(Some("rt-old"), "at-old", past_ms),
            now
        ));
        // Rotated but already expired, or with no refresh token: not worth taking.
        assert!(!adopt_newer_sign_in(
            &mut held,
            creds(Some("rt-new"), "at-new", past_ms),
            now
        ));
        assert!(!adopt_newer_sign_in(
            &mut held,
            creds(None, "at-new", later_ms),
            now
        ));
        assert_eq!(held.access_token, "at-old");
    }

    #[test]
    fn claude_refresh_backoff_escalates_and_bypasses_when_token_changes() {
        let mut backoff = TokenRateLimitBackoff::default();
        let t0 = Instant::now();
        assert_eq!(backoff.remaining("rt-1", t0), None);

        let w1 = backoff.record_rate_limit("rt-1", t0);
        assert_eq!(w1, Duration::from_mins(5));
        assert_eq!(
            backoff.remaining("rt-1", t0 + Duration::from_secs(60)),
            Some(Duration::from_secs(240))
        );
        // A fresh token (e.g. from `claude` CLI) bypasses the old cooldown immediately.
        assert_eq!(
            backoff.remaining("rt-2", t0 + Duration::from_secs(60)),
            None
        );

        // Consecutive 429s escalate up to RATE_LIMIT_MAX_BACKOFF (15 min).
        let t1 = t0 + w1;
        assert_eq!(backoff.remaining("rt-1", t1), None);
        let w2 = backoff.record_rate_limit("rt-1", t1);
        assert_eq!(w2, Duration::from_mins(10));
        let w3 = backoff.record_rate_limit("rt-1", t1 + w2);
        assert_eq!(w3, Duration::from_mins(15));
        let w4 = backoff.record_rate_limit("rt-1", t1 + w2 + w3);
        assert_eq!(w4, Duration::from_mins(15));

        backoff.clear();
        assert_eq!(backoff.remaining("rt-1", t1 + w2 + w3), None);

        let refresh_msg = format_claude_refresh_rate_limit(Duration::from_secs(250));
        assert!(refresh_msg.contains("HTTP 429"));
        assert!(refresh_msg.contains("~5 min"));
        assert!(refresh_msg.contains("`claude`"));
        assert!(!refresh_msg.contains("click Refresh"));

        let usage_msg = format_claude_usage_rate_limit(Duration::from_secs(250));
        assert!(usage_msg.contains("HTTP 429"));
        assert!(usage_msg.contains("~5 min"));
    }

    #[test]
    fn claude_status_errors_and_refresh_outcomes_map_retry_after() {
        let forbidden = claude_usage_status_error(403);
        assert_eq!(forbidden.status, QuotaStatus::Unavailable);
        assert_eq!(forbidden.retry_after, None);

        let limited = claude_usage_status_error(429);
        assert_eq!(limited.status, QuotaStatus::Error);
        assert_eq!(limited.retry_after, Some(RATE_LIMIT_CACHE_TTL));

        let server_err = claude_usage_status_error(503);
        assert_eq!(server_err.status, QuotaStatus::Error);
        assert_eq!(server_err.retry_after, None);

        let preserved = preserve_retry_after(server_err, Duration::from_mins(10));
        assert_eq!(preserved.retry_after, Some(Duration::from_mins(10)));
        let preserved_max = preserve_retry_after(limited, Duration::from_mins(10));
        assert_eq!(preserved_max.retry_after, Some(Duration::from_mins(10)));
        let preserved_unavail = preserve_retry_after(forbidden, Duration::from_mins(10));
        assert_eq!(preserved_unavail.retry_after, None);

        let reauth = RefreshOutcome::ReauthRequired.into_report();
        assert_eq!(reauth.status, QuotaStatus::Unavailable);
        assert_eq!(reauth.retry_after, None);

        let rl = RefreshOutcome::RateLimited {
            message: "slow down".to_owned(),
            retry_after: Duration::from_mins(10),
        }
        .into_report();
        assert_eq!(rl.status, QuotaStatus::Error);
        assert_eq!(rl.retry_after, Some(Duration::from_mins(10)));

        let transient = RefreshOutcome::Transient("oops".to_owned()).into_report();
        assert_eq!(transient.status, QuotaStatus::Error);
        assert_eq!(transient.retry_after, None);

        assert!(!is_token_past_expiry(None, 1_000));
        assert!(is_token_past_expiry(Some(1_000_000), 1_000));
        assert!(!is_token_past_expiry(Some(1_030_000), 1_000));
    }

    #[test]
    fn parse_claude_credentials_decodes_hex_keychain_output() {
        use std::fmt::Write as _;

        let json = r#"{"claudeAiOauth":{"accessToken":"sk-ant-test","refreshToken":"rt-test","expiresAt":1795789999000,"subscriptionType":"max"}}"#;
        let mut hex = String::with_capacity(json.len() * 2);
        for byte in json.bytes() {
            write!(hex, "{byte:02x}").unwrap();
        }
        let parsed = parse_claude_credentials(&hex, ClaudeCredentialSource::Env)
            .expect("hex-encoded keychain JSON parses");
        assert_eq!(parsed.access_token, "sk-ant-test");
        assert_eq!(parsed.refresh_token.as_deref(), Some("rt-test"));
        assert_eq!(parsed.expires_at_ms, Some(1_795_789_999_000));
        assert_eq!(parsed.plan.as_deref(), Some("Max"));
    }

    #[test]
    fn claude_token_expiry_checks_skew_and_missing_timestamp() {
        assert!(!is_token_expired(None, 1_000));
        assert!(is_token_expired(Some(1_000_000), 1_000), "at exact expiry");
        assert!(
            is_token_expired(Some(1_060_000), 1_000),
            "within 60 s skew window"
        );
        assert!(
            !is_token_expired(Some(1_061_000), 1_000),
            "outside 60 s skew window"
        );
    }

    #[test]
    fn claude_refresh_response_parses_and_updates_credentials_preserving_extra_fields() {
        let initial = r#"{"claudeAiOauth":{"accessToken":"old-at","refreshToken":"old-rt","expiresAt":1000,"subscriptionType":"max","scopes":["user:profile","user:inference"]},"extraFlag":true}"#;
        let mut creds =
            parse_claude_credentials(initial, ClaudeCredentialSource::Env).expect("initial parses");
        let reply = r#"{"access_token":"new-at","refresh_token":"new-rt","expires_in":3600}"#;
        let refreshed = parse_claude_refresh_response(reply, 10_000).expect("refresh parses");
        assert_eq!(refreshed.access_token, "new-at");
        assert_eq!(refreshed.refresh_token.as_deref(), Some("new-rt"));
        assert_eq!(refreshed.expires_at_ms, Some(13_600_000));

        apply_claude_refresh(&mut creds, &refreshed);
        assert_eq!(creds.access_token, "new-at");
        assert_eq!(creds.refresh_token.as_deref(), Some("new-rt"));
        assert_eq!(creds.expires_at_ms, Some(13_600_000));
        assert_eq!(creds.raw_json["extraFlag"], Value::Bool(true));
        assert_eq!(
            creds.raw_json["claudeAiOauth"]["accessToken"],
            Value::String("new-at".to_owned())
        );
        assert_eq!(
            creds.raw_json["claudeAiOauth"]["refreshToken"],
            Value::String("new-rt".to_owned())
        );
        assert_eq!(
            creds.raw_json["claudeAiOauth"]["scopes"],
            serde_json::json!(["user:profile", "user:inference"])
        );
        assert_eq!(
            parse_claude_refresh_response(r#"{"access_token":""}"#, 0),
            None
        );
        assert_eq!(parse_claude_refresh_response("not json", 0), None);
    }

    #[test]
    fn claude_credentials_file_writes_atomically_and_parses_keychain_account() {
        let dir = crate::testing::TempDir::new("claude-creds-write");
        let path = dir.path().join(".credentials.json");
        let contents = r#"{"claudeAiOauth":{"accessToken":"fresh-at","refreshToken":"fresh-rt"}}"#;
        write_credentials_file_atomic(&path, contents).expect("atomic write succeeds");
        assert_eq!(fs::read_to_string(&path).unwrap(), contents);
        // A new file holding tokens is the owner's alone.
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&fs::metadata(&path).unwrap().permissions())
                & 0o777,
            0o600
        );

        // Through a link: the link stays, and its target holds the new tokens.
        let target = dir.path().join("dotfiles-credentials.json");
        fs::write(&target, "old").unwrap();
        let link = dir.path().join("linked").join(".credentials.json");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        write_credentials_file_atomic(&link, contents).expect("written through the link");
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), contents);

        // A rename that fails (the target is a folder with something in it) leaves no
        // temporary file with the tokens behind.
        let blocked = dir.path().join("blocked");
        fs::create_dir_all(blocked.join("inside")).unwrap();
        assert!(write_credentials_file_atomic(&blocked, contents).is_err());
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| {
                Path::new(name)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
            })
            .collect();
        assert_eq!(names, Vec::<String>::new());

        let keychain_meta = concat!(
            "keychain: \"/Users/alice/Library/Keychains/login.keychain-db\"\n",
            "attributes:\n",
            "    \"acct\"<blob>=\"alice\"\n",
            "    \"svce\"<blob>=\"Claude Code-credentials\"\n",
        );
        assert_eq!(
            parse_keychain_account(keychain_meta).as_deref(),
            Some("alice")
        );
        assert_eq!(parse_keychain_account("no account line"), None);
    }

    #[test]
    fn hex_decoding_takes_either_case_and_refuses_partial_input() {
        assert_eq!(decode_hex_utf8("4a6b").as_deref(), Some("Jk"));
        assert_eq!(decode_hex_utf8("0x4A6B").as_deref(), Some("Jk"));
        assert_eq!(decode_hex_utf8("7E").as_deref(), Some("~"));
        assert_eq!(decode_hex_utf8(""), None);
        assert_eq!(decode_hex_utf8("4"), None);
        assert_eq!(decode_hex_utf8("4a6"), None);
        assert_eq!(decode_hex_utf8("4g"), None);
        assert_eq!(decode_hex_utf8("ff"), None, "not UTF-8");
    }

    #[test]
    fn rfc3339_refuses_each_malformed_field_and_takes_each_boundary() {
        for valid in [
            "2026-11-25t12:30:45z",
            "2026-12-31T23:59:60Z",
            "2026-11-25T12:30:45+23:59",
            "2026-11-25T12:30:45-00:30",
        ] {
            assert!(parse_rfc3339_secs(valid).is_some(), "{valid}");
        }
        for invalid in [
            "2026-11-25T12:30:4Z",
            "2026/11-25T12:30:45Z",
            "2026-11/25T12:30:45Z",
            "2026-11-25 12:30:45Z",
            "2026-11-25T12-30:45Z",
            "2026-11-25T12:30-45Z",
            "2026-00-25T12:30:45Z",
            "2026-13-25T12:30:45Z",
            "2026-11-00T12:30:45Z",
            "2026-11-25T24:30:45Z",
            "2026-11-25T12:60:45Z",
            "2026-11-25T12:30:61Z",
            "2026-11-25T12:30:45.Z",
            "2026-11-25T12:30:45",
            "2026-11-25T12:30:45ZZ",
            "2026-11-25T12:30:45*02:00",
            "2026-11-25T12:30:45+02-00",
            "2026-11-25T12:30:45+24:00",
            "2026-11-25T12:30:45+02:60",
        ] {
            assert_eq!(parse_rfc3339_secs(invalid), None, "{invalid}");
        }
        assert_eq!(
            parse_rfc3339_secs("1970-01-01T00:00:01+00:01"),
            None,
            "before 1970 in UTC"
        );
    }

    #[test]
    fn claude_extra_usage_alone_is_a_quota_with_what_remains() {
        let extra = |enabled: bool| {
            serde_json::json!({
                "extra_usage": { "is_enabled": enabled, "used_credits": 420, "monthly_limit": 5000 }
            })
            .to_string()
        };
        let report = parse_claude_quota(&extra(true), None);
        assert_eq!(report.status, QuotaStatus::Ok);
        assert_eq!(report.windows.len(), 0);
        let credits = report.credits.unwrap();
        assert!((credits.remaining.unwrap() - 45.8).abs() < 1e-6);
        assert!(!credits.unlimited);

        let report = parse_claude_quota(&extra(false), None);
        assert_eq!(report.status, QuotaStatus::Unavailable);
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
    fn claude_tokens_stay_out_of_debug() {
        let refresh = ClaudeTokenRefresh {
            access_token: "sk-ant-oat-secret".into(),
            refresh_token: Some("sk-ant-ort-secret".into()),
            expires_at_ms: Some(1),
        };
        let creds = ClaudeCredentials {
            access_token: "sk-ant-oat-secret".into(),
            refresh_token: Some("sk-ant-ort-secret".into()),
            expires_at_ms: Some(1),
            plan: Some("max".into()),
            raw_json: serde_json::json!({ "claudeAiOauth": { "accessToken": "sk-ant-oat-secret" } }),
            source: ClaudeCredentialSource::Env,
        };
        for written in [format!("{refresh:?}"), format!("{creds:?}")] {
            assert!(!written.contains("secret"), "{written}");
            assert!(written.contains("expires_at_ms: Some(1)"), "{written}");
        }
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

    #[cfg(target_os = "macos")]
    #[test]
    fn a_keychain_that_cannot_be_read_is_told_from_one_without_the_item() {
        use std::os::unix::process::ExitStatusExt;
        use std::process::ExitStatus;
        let output = |code: i32, stdout: &str, stderr: &str| Output {
            status: ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: stderr.as_bytes().to_vec(),
        };
        assert_eq!(
            keychain_secret(&output(0, " {\"a\":1}\n", "")),
            Ok(Some("{\"a\":1}".to_owned()))
        );
        assert_eq!(keychain_secret(&output(0, " \n", "")), Ok(None));
        assert_eq!(
            keychain_secret(&output(KEYCHAIN_ITEM_NOT_FOUND, "", "not found")),
            Ok(None)
        );
        let denied =
            keychain_secret(&output(128, "", " User canceled the operation.\n")).unwrap_err();
        assert!(
            denied.ends_with("): User canceled the operation."),
            "{denied}"
        );
        let bytes = Output {
            stdout: vec![0xff],
            ..output(0, "", "")
        };
        assert_eq!(
            keychain_secret(&bytes),
            Err("the Keychain item is not UTF-8".to_owned())
        );

        // A write: only a clean exit with nothing said is one that took.
        assert_eq!(keychain_written(&output(0, "", "\n")), Ok(()));
        let said = keychain_written(&output(0, "", "SecKeychainItemModify: denied\n")).unwrap_err();
        assert!(said.ends_with("): SecKeychainItemModify: denied"), "{said}");
        assert!(keychain_written(&output(1, "", "")).is_err());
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

    /// `security -i` exits 0 when its command failed, and says so on stderr: a real child's
    /// stderr reaches [`keychain_written`], and a run that keeps none drops it.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_write_that_exits_0_but_says_it_failed_is_not_written() {
        let failing = || {
            let mut cmd = Command::new("/bin/sh");
            cmd.args([
                "-c",
                "cat >/dev/null; echo 'SecKeychainItemModify: denied' >&2",
            ])
            .stdin(Stdio::piped());
            cmd
        };
        let output = run_timed_keeping_stderr(
            &mut failing(),
            Some(b"add-generic-password\n"),
            PROBE_TIMEOUT,
        )
        .unwrap();
        assert!(output.status.success());
        let said = keychain_written(&output).unwrap_err();
        assert!(said.ends_with("): SecKeychainItemModify: denied"), "{said}");

        let dropped = run_timed(&mut failing(), Some(b"x\n"), PROBE_TIMEOUT).unwrap();
        assert!(dropped.stderr.is_empty(), "curl's stderr is not kept");

        // More than is kept, and more than a pipe holds: the child is not blocked on it.
        let loud = run_timed_keeping_stderr(
            Command::new("/bin/sh").args(["-c", "head -c 200000 /dev/zero >&2; echo done"]),
            None,
            PROBE_TIMEOUT,
        )
        .unwrap();
        assert_eq!(loud.stdout, b"done\n");
        assert_eq!(loud.stderr.len(), 16 * 1024);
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
    fn a_missing_credentials_file_is_not_signed_in_but_an_unreadable_one_is_an_error() {
        use std::os::unix::fs::PermissionsExt;

        let dir = crate::testing::TempDir::new("quota-creds");
        assert_eq!(
            read_credentials_file(&dir.path().join("absent.json")),
            Ok(None)
        );
        let unreadable = dir.path().join("unreadable.json");
        fs::write(&unreadable, "{}").unwrap();
        fs::set_permissions(&unreadable, fs::Permissions::from_mode(0o000)).unwrap();
        let error = read_credentials_file(&unreadable).unwrap_err();
        assert!(error.starts_with("cannot read "), "{error}");
        // A path through a file fails before the file is opened, and is not "missing" either.
        let through_a_file = unreadable.join("credentials.json");
        let error = read_credentials_file(&through_a_file).unwrap_err();
        assert!(error.starts_with("cannot read "), "{error}");
    }

    #[test]
    fn credentials_files_are_read_only_when_regular_and_small() {
        let dir = crate::testing::TempDir::new("quota-creds-kinds");
        let small = dir.path().join("small.json");
        fs::write(&small, r#"{"access_token":"tok"}"#).unwrap();
        assert_eq!(
            read_credentials_file(&small),
            Ok(Some(r#"{"access_token":"tok"}"#.to_owned()))
        );

        let limit = usize::try_from(MAX_CREDENTIALS_BYTES).unwrap();
        let at_limit = dir.path().join("at-limit.json");
        fs::write(&at_limit, vec![b' '; limit]).unwrap();
        assert!(read_credentials_file(&at_limit).is_ok_and(|raw| raw.unwrap().len() == limit));
        let huge = dir.path().join("huge.json");
        fs::write(&huge, vec![b' '; limit + 1]).unwrap();
        let error = read_credentials_file(&huge).unwrap_err();
        assert!(error.ends_with("is larger than 65536 bytes"), "{error}");

        // Opening a FIFO with no writer would block forever, so this test hangs if the kind
        // check is missing.
        let fifo = dir.path().join("fifo.json");
        let made = Command::new("/usr/bin/mkfifo").arg(&fifo).status().unwrap();
        assert!(made.success());
        let error = read_credentials_file(&fifo).unwrap_err();
        assert!(error.ends_with("is not a regular file"), "{error}");
        let error = read_credentials_file(dir.path()).unwrap_err();
        assert!(error.ends_with("is not a regular file"), "{error}");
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
