//! On-demand background probes for live provider account quotas and rate-limit windows.
//!
//! Each probe runs on a short-lived thread; every subprocess it starts has a hard timeout,
//! and its process group is killed once its output ends or at the timeout, matching
//! `agents::Scanner` (`run_timed`). Results are cached briefly in memory so reopening the Usage
//! dialog does not spam provider endpoints, the last reading of each agent is kept in a file for
//! the next start, and nothing runs while the dialog is closed. Secrets
//! (OAuth tokens) are piped to `/usr/bin/curl` over stdin (`--config -`), never passed in process
//! arguments.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
#[cfg(test)]
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::acp::METHOD_NOT_FOUND;
use crate::agents;
use crate::child::{self, Keep};
use crate::sync::lock;
use crate::usage::now_secs;
use crate::usage::parse_rfc3339_secs;

mod claude;
mod claude_code;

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

/// Maximum cooldown after repeated HTTP 429 responses on Claude's usage endpoint.
const RATE_LIMIT_MAX_BACKOFF: Duration = Duration::from_mins(15);

/// Hard limit on one subprocess a probe runs (`security`, `curl`, `codex app-server`,
/// `agy -p /usage`, `claude -p /usage`, or `grok agent stdio`). Most probes run one; Claude's
/// usually two (the Keychain read, then the usage request). When that request is refused it reads
/// the Keychain again, and asks again if Claude Code changed the token meanwhile; then, as with an
/// expired one, it asks Claude Code itself (its version, `/usage`, then whether
/// it is signed in). Arbitrary: long enough for `agy` to start its local language server when
/// cold, short enough that the dialog does not show "Loading" for long.
const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// How long an in-flight `Loading` entry stays fresh before a later poll replaces its probe.
/// Covers the seven subprocesses Claude's probe runs at most, each at its limit.
const LOADING_TIMEOUT: Duration =
    Duration::from_secs(PROBE_TIMEOUT.as_secs() * 6 + claude_code::USAGE_TIMEOUT.as_secs() + 10);

/// How long a saved reading's window counts when it does not say when it resets: a 5-hour one no
/// longer than it lasts, any other a day.
const SAVED_SESSION_AGE: Duration = Duration::from_hours(5);
const SAVED_WINDOW_AGE: Duration = Duration::from_hours(24);

/// Most bytes of the saved readings read. Arbitrary: a few agents' numbers take under 10 KB.
const MAX_SAVED_BYTES: u64 = 1 << 20;

/// Result of checking Autopilot's quota gate for a pipeline's agents.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum QuotaGate {
    /// Every agent has a fresh reading below the limit, or has no live provider quota source.
    Allowed,
    /// At least one agent's active primary window meets or exceeds the configured threshold.
    OverLimit { agent: String, used_percent: f64 },
    /// At least one quota-probed agent lacks a fresh reading (never probed, loading, or older
    /// than [`GATE_MAX_AGE`]): fail closed, trigger a probe, and retry once fresh.
    NeedsRefresh(Vec<String>),
}

/// Whether `name` is a built-in agent backed by a live provider quota probe.
pub(crate) fn has_live_quota(name: &str) -> bool {
    matches!(name, "Claude" | "Codex" | "Antigravity" | "Grok")
}

/// State of a live quota probe for one agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum QuotaStatus {
    Loading,
    Ok,
    Unavailable,
    Error,
}

/// One rolling or per-model quota window reported by a provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
#[derive(Debug, Clone, Serialize, Deserialize)]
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

impl CreditInfo {
    /// Credits in US dollars called `label`, with no amount known.
    fn usd(label: &str) -> Self {
        Self {
            label: label.to_owned(),
            used: None,
            limit: None,
            remaining: None,
            currency: Some("USD".to_owned()),
            unlimited: false,
        }
    }

    /// Credits in US dollars called `label`, `used` of `limit` spent.
    fn usd_of_limit(label: &str, used: f64, limit: f64) -> Self {
        Self {
            used: Some(used),
            limit: Some(limit),
            remaining: Some((limit - used).max(0.0)),
            ..Self::usd(label)
        }
    }
}

/// Normalized live quota report for one agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// For an `Error` report, or one that needs the engineer, as the poller keeps it: when it
    /// checks again by itself, the first time it is asked from then on (Unix seconds). The
    /// message's "retrying in ~N min" was worked out when the check failed and goes stale; this
    /// says when, so the page can ask again then and say so (issue #346).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) retry_at: Option<u64>,
    /// True when `status == QuotaStatus::Unavailable` represents an unverified/failed quota
    /// check (expired OAuth token, HTTP 403, or outdated CLI) rather than a confirmed
    /// quota-free account (e.g. API key mode). Keeps Autopilot's quota gate fail-closed and
    /// preserves any prior `last_ok` reading.
    #[serde(skip)]
    pub(crate) unverified_unavailable: bool,
    /// Read by an earlier Postil ([`read_saved`]): shown until a check of this one gets through,
    /// but never acted on, as the engineer may have signed in to another account since.
    #[serde(skip)]
    pub(crate) is_saved: bool,
    /// True when only the engineer can mend the check: sign in again, say. The page then marks the
    /// agent in the top bar, and `message` says what to do. Kept while the next check runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) needs_action: bool,
}

impl QuotaReport {
    /// A report of `status` that says nothing more.
    fn empty(status: QuotaStatus) -> Self {
        Self {
            status,
            plan: None,
            windows: Vec::new(),
            credits: None,
            message: None,
            fetched_at: None,
            retry_after: None,
            retry_at: None,
            unverified_unavailable: false,
            is_saved: false,
            needs_action: false,
        }
    }

    pub(crate) fn loading() -> Self {
        Self::empty(QuotaStatus::Loading)
    }

    /// A reading taken now: the account's plan, its windows and its credits.
    fn ok(plan: Option<String>, windows: Vec<QuotaWindow>, credits: Option<CreditInfo>) -> Self {
        Self {
            plan,
            windows,
            credits,
            fetched_at: Some(now_secs()),
            ..Self::empty(QuotaStatus::Ok)
        }
    }

    /// A report of `status` that carries forward the plan, windows, credits and time of
    /// `last_ok`, the last successful one, so the agent stays visible in the UI meanwhile.
    fn carrying(status: QuotaStatus, last_ok: &Self) -> Self {
        Self {
            plan: last_ok.plan.clone(),
            windows: last_ok.windows.clone(),
            credits: last_ok.credits.clone(),
            fetched_at: last_ok.fetched_at,
            ..Self::empty(status)
        }
    }

    pub(crate) fn unavailable(message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            fetched_at: Some(now_secs()),
            ..Self::empty(QuotaStatus::Unavailable)
        }
    }

    /// An `Unavailable` report shown to the UI when quota could not be verified (expired OAuth
    /// session, HTTP 403, or outdated CLI) so Autopilot's quota gate stays fail-closed instead
    /// of wiping `last_ok` and treating the account as unlimited.
    pub(crate) fn unavailable_unverified(message: impl Into<String>) -> Self {
        Self {
            unverified_unavailable: true,
            ..Self::unavailable(message)
        }
    }

    pub(crate) fn error(message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            fetched_at: Some(now_secs()),
            ..Self::empty(QuotaStatus::Error)
        }
    }

    /// This report, as one only the engineer can mend by doing what its message says.
    fn needing_action(self) -> Self {
        Self {
            needs_action: true,
            ..self
        }
    }

    /// A report of an account that is signed out in the provider's own words, `message`, with the
    /// `command` that signs in when they do not name it.
    fn signed_out_saying(message: &str, command: &str) -> Self {
        Self::signed_out(with_command(message, command))
    }

    /// A report of an account that is signed out, `message` saying how to sign in.
    fn signed_out(message: impl Into<String>) -> Self {
        Self::unavailable(message).needing_action()
    }

    pub(crate) fn rate_limited(message: impl Into<String>, retry_after: Duration) -> Self {
        Self {
            retry_after: Some(retry_after),
            ..Self::error(message)
        }
    }

    /// Whether Autopilot's quota gate may act on this report at `now`: it is no older than
    /// [`GATE_MAX_AGE`]. One fetched "later" than now was read before the clock went back: how
    /// old it is is unknown, so it is not trusted, past [`CLOCK_SKEW`].
    fn is_current(&self, now: u64) -> bool {
        self.fetched_at.is_some_and(|at| {
            at <= now.saturating_add(CLOCK_SKEW.as_secs())
                && now.saturating_sub(at) <= GATE_MAX_AGE.as_secs()
        })
    }

    /// Puts agent `name`'s most used window in `worst` when it is used more than the one
    /// there. Only the primary windows count when the report has any, and none that has reset
    /// by `now`.
    fn raise_worst(&self, name: &str, now: u64, worst: &mut Option<(String, f64)>) {
        let has_primary = self.windows.iter().any(|w| w.short_label.is_some());
        for window in &self.windows {
            if (has_primary && window.short_label.is_none())
                || window.resets_at.is_some_and(|at| at <= now)
            {
                continue;
            }
            if worst
                .as_ref()
                .is_none_or(|(_, pct)| window.used_percent > *pct)
            {
                *worst = Some((name.to_owned(), window.used_percent));
            }
        }
    }
}

/// Function that probes one built-in agent's live provider quota.
type ProbeFn = Arc<dyn Fn(&str, &OsStr) -> QuotaReport + Send + Sync>;

/// Which cached quota reports [`QuotaPoller::query`] serves and which it probes again.
#[derive(Debug, Clone, Copy)]
pub(crate) enum QuotaFetch {
    /// Serve cached reports; probe only an entry that is missing, older than
    /// [`CACHE_TTL`] (or [`ERROR_CACHE_TTL`] / `retry_after` for failed probes and those that
    /// need the engineer), or in flight past [`LOADING_TIMEOUT`]. `GET /api/usage`.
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
    /// How long a cached `Error` report, or one that needs the engineer, stays fresh.
    /// Always [`ERROR_CACHE_TTL`] outside tests.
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
    /// Where the last successful readings are kept for the next start, if anywhere.
    file: Option<PathBuf>,
    /// Those of the last time Postil ran, for an agent not asked about since.
    saved: HashMap<String, QuotaReport>,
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

impl CachedQuota {
    /// The last successful reading, when the quota gate may act on it at `now`.
    fn current_ok(&self, now: u64) -> Option<&QuotaReport> {
        let report = if self.report.status == QuotaStatus::Ok {
            Some(&self.report)
        } else {
            self.last_ok.as_ref()
        };
        report.filter(|report| !report.is_saved && report.is_current(now))
    }
}

impl QuotaPoller {
    /// A poller using the real provider probes, which keeps each last successful reading in `file`.
    /// Starts no background work until asked.
    pub(crate) fn live(file: Option<PathBuf>) -> Self {
        Self::new(probe_agent).keeping(file)
    }

    /// Takes the readings `file` holds, and keeps each new one there.
    fn keeping(self, file: Option<PathBuf>) -> Self {
        {
            let mut state = lock(&self.state);
            state.saved = file
                .as_deref()
                .map_or_default(|file| read_saved(file, now_secs()));
            state.file = file;
        }

        self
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
    #[cfg(test)]
    pub(crate) fn cached_max_used_percent(&self, names: &[&str]) -> Option<(String, f64)> {
        self.max_used_percent_at(names, now_secs())
    }

    /// [`Self::cached_max_used_percent`] as of `now`, in seconds since the Unix epoch.
    #[cfg(test)]
    fn max_used_percent_at(&self, names: &[&str], now: u64) -> Option<(String, f64)> {
        let state = lock(&self.state);
        let mut worst = None;
        for &name in names {
            if let Some(report) = state
                .entries
                .get(name)
                .and_then(|entry| entry.current_ok(now))
            {
                report.raise_worst(name, now, &mut worst);
            }
        }

        worst
    }

    /// Evaluates Autopilot's fail-closed quota gate for `names` against `threshold` (0–100):
    /// blocks if any agent has a fresh reading at or above `threshold`, asks for a background
    /// refresh (fail-closed) when any quota-probed agent lacks a fresh reading within
    /// [`GATE_MAX_AGE`], and allows only when all agents are below `threshold` or have no live
    /// quota source.
    pub(crate) fn check_gate(&self, names: &[&str], threshold: f64) -> QuotaGate {
        self.check_gate_at(names, threshold, now_secs())
    }

    fn check_gate_at(&self, names: &[&str], threshold: f64, now: u64) -> QuotaGate {
        let state = lock(&self.state);
        let mut worst: Option<(String, f64)> = None;
        let mut stale: Vec<String> = Vec::new();

        for &name in names {
            let entry = state.entries.get(name);
            if let Some(report) = entry.and_then(|entry| entry.current_ok(now)) {
                report.raise_worst(name, now, &mut worst);
                continue;
            }

            let fresh_unavailable = entry.is_some_and(|entry| {
                entry.report.status == QuotaStatus::Unavailable
                    && !entry.report.unverified_unavailable
                    && entry.report.is_current(now)
            });
            if !fresh_unavailable && has_live_quota(name) && !stale.iter().any(|seen| seen == name)
            {
                stale.push(name.to_owned());
            }
        }

        if let Some((agent, used_percent)) = worst
            && used_percent >= threshold
        {
            return QuotaGate::OverLimit {
                agent,
                used_percent,
            };
        }
        if !stale.is_empty() {
            return QuotaGate::NeedsRefresh(stale);
        }

        QuotaGate::Allowed
    }

    /// The report kept for `name`, as the last ask left it, without starting a probe: what
    /// Autopilot says of a quota it holds launches for.
    pub(crate) fn cached(&self, name: &str) -> Option<QuotaReport> {
        lock(&self.state)
            .entries
            .get(name)
            .map(|entry| entry.report.clone())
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
                        // Asked again as soon as a failed one: the engineer may have signed in.
                        QuotaStatus::Ok | QuotaStatus::Unavailable
                            if !entry.report.needs_action =>
                        {
                            matches!(fetch, QuotaFetch::Cached) && age < self.cache_ttl
                        }
                        QuotaStatus::Ok | QuotaStatus::Unavailable | QuotaStatus::Error => {
                            matches!(fetch, QuotaFetch::Cached)
                                && age < error_wait(&entry.report, self.error_cache_ttl)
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
                    .map_or_else(|| state.saved.get(name), |entry| entry.last_ok.as_ref())
                    .cloned();
                let probe = state.next_probe;
                state.next_probe += 1;
                let mut loading = prev_last_ok
                    .as_ref()
                    .map_or_else(QuotaReport::loading, |ok| {
                        QuotaReport::carrying(QuotaStatus::Loading, ok)
                    });
                if let Some(entry) = state.entries.get(name)
                    && entry.report.needs_action
                {
                    loading.needs_action = true;
                    loading.message.clone_from(&entry.report.message);
                }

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
        let error_ttl = self.error_cache_ttl;

        let spawned = std::thread::Builder::new()
            .name(format!("quota-{name}"))
            .spawn(move || {
                let report = crate::panics::catch(|| probe_fn(&agent_name, &path))
                    .unwrap_or_else(QuotaReport::error);
                store(&shared, &agent_name, probe, report, error_ttl);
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
                self.error_cache_ttl,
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
///
/// A failed check, or one that needs the engineer, is stamped with when it is checked again
/// ([`QuotaReport::retry_at`]): `error_ttl`, or the cooldown the provider asked for when longer,
/// from now.
fn store(
    state: &Mutex<PollerState>,
    name: &str,
    probe: u64,
    mut report: QuotaReport,
    error_ttl: Duration,
) {
    // What the file is to hold of `name` from now on, written once the state is free again.
    let mut to_save: Option<Option<QuotaReport>> = None;
    if report.status == QuotaStatus::Error || report.needs_action {
        let wait = error_wait(&report, error_ttl);
        report.retry_at = Some(now_secs().saturating_add(wait.as_secs()));
    }
    let mut guard = lock(state);
    let state = &mut *guard;
    if let Some(entry) = state.entries.get_mut(name)
        && entry.probe == probe
    {
        entry.updated = Instant::now();
        match report.status {
            QuotaStatus::Ok => {
                entry.last_ok = Some(report.clone());
                entry.report = report.clone();
                to_save = Some(Some(report));
            }
            QuotaStatus::Error => {
                if let Some(ok) = &entry.last_ok {
                    entry.report = QuotaReport {
                        message: report.message,
                        retry_after: report.retry_after,
                        retry_at: report.retry_at,
                        needs_action: report.needs_action,
                        ..QuotaReport::carrying(QuotaStatus::Error, ok)
                    };
                } else {
                    entry.report = report;
                }
            }
            QuotaStatus::Unavailable => {
                let is_verified = !report.unverified_unavailable;
                entry.report = report;
                if is_verified {
                    entry.last_ok = None;
                    to_save = Some(None);
                }
            }
            QuotaStatus::Loading => {
                entry.report = report;
            }
        }
    }

    let file = state.file.clone();
    drop(guard);
    if let Some((file, reading)) = file.zip(to_save) {
        keep_saved(&file, name, reading);
    }
}

/// The readings `file` holds of when Postil last ran, by agent, with only the windows that did not
/// reset by `now`. None from a file that is not there or cannot be read: each is asked for again.
fn read_saved(file: &Path, now: u64) -> HashMap<String, QuotaReport> {
    // Looked at before it is opened: a FIFO would hold the start up.
    let is_readable =
        fs::metadata(file).is_ok_and(|found| found.is_file() && found.len() <= MAX_SAVED_BYTES);
    let bytes = is_readable.then(|| fs::read(file).ok()).flatten();
    let mut saved: HashMap<String, QuotaReport> = bytes
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    saved.retain(|_, report| {
        report.is_saved = true;
        let read_at = report.fetched_at.unwrap_or(0);
        report.windows.retain(|window| {
            let is_session = window.short_label.as_deref() == Some("5h");
            let lasts = if is_session {
                SAVED_SESSION_AGE
            } else {
                SAVED_WINDOW_AGE
            };
            let ends = read_at.saturating_add(lasts.as_secs());

            window.resets_at.unwrap_or(ends) > now
        });

        !report.windows.is_empty() || report.credits.is_some()
    });

    saved
}

/// Keeps `reading` as agent `name`'s in `file`, or takes the one there out. The others stay as the
/// file has them, which another window may have written; of two windows that write at once, one's
/// is lost, and is read again at its next check. What cannot be written is asked for again
/// at the next start.
fn keep_saved(file: &Path, name: &str, reading: Option<QuotaReport>) {
    static WRITES: Mutex<()> = Mutex::new(());
    let _writing = lock(&WRITES);
    let mut saved = read_saved(file, now_secs());
    match reading {
        Some(reading) => saved.insert(name.to_owned(), reading),
        None => saved.remove(name),
    };
    drop(crate::files::save_json_relaxed(file, &saved));
}

/// How long a failed check `report` is kept before the next ask checks again: `error_ttl`,
/// or the cooldown the provider asked for (HTTP 429) when that is longer.
fn error_wait(report: &QuotaReport, error_ttl: Duration) -> Duration {
    report
        .retry_after
        .map_or(error_ttl, |wait| wait.max(error_ttl))
}

/// Dispatches a live quota probe for a built-in agent name.
fn probe_agent(name: &str, search_path: &OsStr) -> QuotaReport {
    match name {
        "Claude" => probe_claude(search_path),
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

/// Private `0o700` per-probe directory outside any project, removed on drop so unsandboxed
/// quota probes never share a predictable temp directory with other local users.
struct QuotaProbeDir(std::path::PathBuf);

impl QuotaProbeDir {
    fn create() -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt as _;
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);

        let pid = std::process::id();
        for _ in 0..16 {
            let seq = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("postil-quota-{pid}-{seq}"));
            let mut builder = fs::DirBuilder::new();
            builder.mode(0o700);
            match builder.create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }

        Err(std::io::Error::new(
            ErrorKind::AlreadyExists,
            "could not create a unique quota probe directory",
        ))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for QuotaProbeDir {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

fn probe_codex(search_path: &OsStr) -> QuotaReport {
    let Some(program) = agents::find_program("codex", search_path) else {
        return QuotaReport::unavailable("Codex CLI not found on PATH");
    };

    let cwd = match QuotaProbeDir::create() {
        Ok(dir) => dir,
        Err(error) => return QuotaReport::error(format!("cannot make the probe folder: {error}")),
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
    let result = query_stdio_server(
        Command::new(&program)
            .arg("app-server")
            .current_dir(cwd.path())
            .env("PATH", search_path),
        "codex app-server",
        requests,
        |_, stdout| collect_codex_replies(stdout),
    );

    match result {
        Ok((account, limits)) => parse_codex_quota(account.as_ref(), limits.as_ref()),
        Err(message) => QuotaReport::error(message),
    }
}

/// Starts `command`, a JSON-RPC stdio server, in a process group of its own, sends it
/// `requests`, collects its replies as [`exchange`] says, and ends the group.
fn query_stdio_server<T: Send + 'static>(
    command: &mut Command,
    server_name: &'static str,
    requests: &str,
    collect: impl FnOnce(&mut ChildStdin, ChildStdout) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let mut child = command
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("could not start {server_name}: {error}"))?;
    let reply = exchange(&mut child, server_name, requests, collect);
    drop(child::end(&mut child));

    reply
}

/// Sends `requests` to a running JSON-RPC stdio server and collects its replies within
/// [`PROBE_TIMEOUT`]. `collect` gets the child's stdin too, to send a request that must wait
/// for an earlier reply; stdin stays open until `collect` returns. Does not stop the child.
fn exchange<T: Send + 'static>(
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

/// What `read` takes from the first of `keys` in `json` that holds such a value.
fn first_of<'a, T>(
    json: &'a Value,
    keys: &[&str],
    read: impl Fn(&'a Value) -> Option<T>,
) -> Option<T> {
    keys.iter().find_map(|key| json.get(key).and_then(&read))
}

/// The text of `value`, trimmed; `None` when it is blank or not a string.
fn trimmed_str(value: &Value) -> Option<&str> {
    value.as_str().map(str::trim).filter(|s| !s.is_empty())
}

/// Extracts an `initialize` error message when `"error"` is present and non-null.
fn rpc_init_error(msg: &Value, server_name: &str) -> Option<String> {
    let err = msg.get("error").filter(|v| !v.is_null())?;
    Some(err.get("message").and_then(trimmed_str).map_or_else(
        || format!("{server_name} refused initialize"),
        bounded_provider_text,
    ))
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
    let account = account.and_then(|msg| msg.get("result"));
    let named = |key: &str, in_account: &str| {
        account
            .and_then(|res| {
                res.get(key)
                    .filter(|value| !value.is_null())
                    .or_else(|| res.get("account")?.get(in_account))
            })
            .and_then(Value::as_str)
    };
    let auth_mode = named("authMode", "type");
    let plan = named("planType", "planType")
        .filter(|s| !s.is_empty())
        .map(title_case);

    if matches!(auth_mode, Some("apikey" | "apiKey" | "api_key")) {
        return QuotaReport::unavailable("API key mode — no subscription quota window");
    }

    // A model provider of the engineer's own, or a local one, which needs no OpenAI account.
    if account
        .and_then(|res| res.get("requiresOpenaiAuth"))
        .is_some_and(|needs| *needs == Value::Bool(false))
    {
        return QuotaReport::unavailable("No OpenAI account in use — no quota window");
    }

    // An account read that names no account: signed out, so there is no quota to read.
    if account
        .and_then(|res| res.get("account"))
        .is_some_and(Value::is_null)
    {
        return QuotaReport::signed_out("Not signed in — run `codex login` in a terminal");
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
        // Its account read answers from what is stored, so a sign-in the provider no longer
        // takes shows only here.
        if says_signed_out(message) {
            return QuotaReport::error(with_command(message, "codex login")).needing_action();
        }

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

    let balance = credits
        .get("balance")
        .and_then(|val| {
            val.as_f64()
                .or_else(|| val.as_str().and_then(|s| s.parse::<f64>().ok()))
        })
        .filter(|v| v.is_finite());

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
    let cwd = match QuotaProbeDir::create() {
        Ok(dir) => dir,
        Err(error) => return QuotaReport::error(format!("cannot make the probe folder: {error}")),
    };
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
            .current_dir(cwd.path())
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
            QuotaReport::signed_out("Not signed in — run `agy login` in a terminal")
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
        return if exit_ok {
            QuotaReport::unavailable("Antigravity reported no active quota windows")
        } else {
            QuotaReport::signed_out("Not signed in — run `agy login` in a terminal")
        };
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
    Some(if says_signed_out(msg) {
        QuotaReport::signed_out_saying(msg, "agy login")
    } else {
        QuotaReport::error(bounded_provider_text(msg))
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
        let finite =
            |keys: &[&str]| first_of(bucket, keys, Value::as_f64).filter(|val| val.is_finite());
        let used = finite(&["remaining_fraction", "remainingFraction"])
            .map(|rem| (1.0 - rem) * 100.0)
            .or_else(|| finite(&["used_percent", "usedPercent"]));
        let Some(used) = used else {
            continue;
        };

        let (suffix, short, rank) = antigravity_window_labels(
            bucket.get("window").and_then(Value::as_str),
            bucket.get("name").and_then(Value::as_str),
        );
        // Unused buckets report `"1970-01-01T00:00:00Z"` (epoch 0), which means no timer has
        // started yet rather than an imminent reset.
        let reset_keys = ["reset_time", "resetTime", "resets_at", "resetsAt"];
        let resets_at = first_of(bucket, &reset_keys, Value::as_str)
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
    let cwd = match QuotaProbeDir::create() {
        Ok(dir) => dir,
        Err(error) => return QuotaReport::error(format!("cannot make the probe folder: {error}")),
    };
    let has_api_key = std::env::var_os("XAI_API_KEY").is_some_and(|val| !val.is_empty());

    // Grok 2.x exposes a direct `grok usage --json` subcommand; prefer it before legacy stdio.
    if let Some(report) = probe_grok_usage_cli(&program, cwd.path(), search_path, has_api_key) {
        return report;
    }

    // Never mutate the user's installed `grok` binary from a read-only quota probe: return the
    // report as-is so the user can choose to run `grok update` manually.
    probe_grok_stdio(&program, cwd.path(), search_path, has_api_key)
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
    if !value.is_object() || value.get("jsonrpc").is_some() {
        return None;
    }
    let status = value.get("status").and_then(Value::as_str);
    let used = first_of(value, &["usedPercent", "used_percent"], Value::as_f64);
    if status.is_none() && used.is_none() && value.get("plan").is_none() {
        return None;
    }

    if let Some(st) = status
        && !st.eq_ignore_ascii_case("ok")
        && used.is_none()
    {
        let message_keys = ["message", "error", "detail", "reason"];
        let explicit_message = first_of(value, &message_keys, trimmed_str);
        let is_unauth = st.eq_ignore_ascii_case("unavailable")
            || st.eq_ignore_ascii_case("unauthenticated")
            || explicit_message.is_some_and(says_signed_out);
        let message = explicit_message.unwrap_or(if is_unauth {
            "Not signed in — run `grok login` in a terminal"
        } else {
            "Grok CLI reported a quota error"
        });

        let bounded = bounded_provider_text(message);
        // "unavailable" with words of its own may be about something else than the sign-in, and an
        // API key needs none.
        let is_signed_out = !has_api_key
            && (st.eq_ignore_ascii_case("unauthenticated")
                || explicit_message.is_none_or(says_signed_out));

        return Some(match (is_unauth, is_signed_out) {
            (true, true) => QuotaReport::signed_out_saying(message, "grok login"),
            (true, false) => QuotaReport::unavailable(bounded),
            (false, _) => QuotaReport::error(bounded),
        });
    }

    let plan = value
        .get("plan")
        .and_then(Value::as_str)
        .and_then(grok_plan);
    let window = used.map(|used| {
        let resets_at = first_of(value, &["resetsAt", "resets_at"], Value::as_str);
        grok_window(
            used,
            value.get("period").and_then(Value::as_str),
            resets_at.and_then(parse_rfc3339_secs),
        )
    });
    let credits = first_of(value, &["payAsYouGo", "pay_as_you_go"], |payg| {
        payg.is_object().then_some(payg)
    })
    .and_then(parse_grok_pay_as_you_go);

    Some(grok_report(plan, window, credits, has_api_key))
}

/// The name of a Grok plan as the page shows it, on one line; `None` when it is blank.
fn grok_plan(name: &str) -> Option<String> {
    let name = name.replace(['\r', '\n'], " ");
    let name = name.trim();
    (!name.is_empty()).then(|| title_case(&bounded_provider_text(name)))
}

/// The account's one Grok window, of which `used` percent is spent.
fn grok_window(used: f64, period: Option<&str>, resets_at: Option<u64>) -> QuotaWindow {
    let (label, short_label) = grok_period_labels(period);

    QuotaWindow {
        label: label.to_owned(),
        short_label: Some(short_label.to_owned()),
        model: None,
        used_percent: clamp_percent(used),
        resets_at,
        detail: None,
    }
}

/// The report of a Grok reply that was read: `Unavailable` when it names neither a window nor
/// credits.
fn grok_report(
    plan: Option<String>,
    window: Option<QuotaWindow>,
    credits: Option<CreditInfo>,
    has_api_key: bool,
) -> QuotaReport {
    if window.is_none() && credits.is_none() {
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

    QuotaReport::ok(plan, window.into_iter().collect(), credits)
}

fn parse_grok_pay_as_you_go(payg: &Value) -> Option<CreditInfo> {
    const LABEL: &str = "Pay-as-you-go";

    let mode = payg.get("mode").and_then(Value::as_str).unwrap_or("");
    let cents = |keys: &[&str]| {
        first_of(payg, keys, Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|c| c / 100.0)
    };
    let used = cents(&["usedCents", "used_cents"]);

    if mode.eq_ignore_ascii_case("unlimited") {
        return Some(CreditInfo {
            used,
            unlimited: true,
            ..CreditInfo::usd(LABEL)
        });
    }

    if let Some(limit) = cents(&["limitCents", "limit_cents"]).filter(|&cap| cap > 0.0) {
        return Some(CreditInfo::usd_of_limit(LABEL, used.unwrap_or(0.0), limit));
    }

    let remaining = cents(&["remainingCents", "remaining_cents"]).filter(|&bal| bal > 0.0)?;

    Some(CreditInfo {
        used,
        remaining: Some(remaining),
        ..CreditInfo::usd(LABEL)
    })
}

fn probe_grok_stdio(
    program: &Path,
    cwd: &Path,
    search_path: &OsStr,
    has_api_key: bool,
) -> QuotaReport {
    let initialize = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","#,
        r#""params":{"protocolVersion":1,"clientCapabilities":"#,
        r#"{"fs":{"readTextFile":false,"writeTextFile":false},"#,
        r#""terminal":false,"elicitation":{"form":{}}}}}"#,
        "\n",
    );
    let result = query_stdio_server(
        Command::new(program)
            .args(["agent", "stdio"])
            .current_dir(cwd)
            .env("PATH", search_path),
        "grok agent stdio",
        initialize,
        collect_grok_reply,
    );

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
            return QuotaReport {
                needs_action: !has_api_key,
                ..QuotaReport::unavailable_unverified(
                    "Update Grok CLI (`grok update`) to check live quota",
                )
            };
        }
        // Grok's `message` can be a bare "Internal error" whose `data` says what went wrong.
        let message = first_of(error, &["data", "message"], trimmed_str)
            .unwrap_or("Not signed in — run `grok login` in a terminal");

        // Only signing in again ends an error about credentials: there is no quota to read.
        // Another (a billing service that timed out, say) keeps the last reading.
        let bounded = bounded_provider_text(message);

        return match (says_signed_out(message), has_api_key) {
            (true, false) => QuotaReport::signed_out_saying(message, "grok login"),
            (true, true) => QuotaReport::unavailable(bounded),
            (false, _) => QuotaReport::error(bounded),
        };
    }
    let Some(result) = billing_msg.get("result").filter(|v| v.is_object()) else {
        return QuotaReport::error("Grok did not return billing data");
    };

    let plan_keys = ["subscription_tier", "subscriptionTier"];
    let plan = first_of(result, &plan_keys, Value::as_str).and_then(grok_plan);

    let mut window = None;
    let mut credits = None;
    if let Some(config) = result.get("config").filter(|v| v.is_object()) {
        // Only emit a window when `creditUsagePercent` is explicitly present: omitting it is
        // not 0% consumption.
        let used_keys = ["creditUsagePercent", "credit_usage_percent"];
        window = first_of(config, &used_keys, Value::as_f64).map(|used| {
            let period = first_of(config, &["currentPeriod", "current_period"], |period| {
                period.is_object().then_some(period)
            });
            let resets_at = period
                .and_then(|p| p.get("end").and_then(Value::as_str))
                .or_else(|| config.get("billingPeriodEnd").and_then(Value::as_str))
                .and_then(parse_rfc3339_secs);
            let kind = period.and_then(|p| p.get("type")).and_then(Value::as_str);

            grok_window(used, kind, resets_at)
        });
        credits = parse_grok_credits(config);
    }

    grok_report(plan, window, credits, has_api_key)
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

        return Some(CreditInfo::usd_of_limit("On-demand", used, limit));
    }
    let remaining = amount(&["prepaidBalance", "prepaid_balance"]).filter(|&bal| bal > 0.0)?;

    Some(CreditInfo {
        remaining: Some(remaining),
        ..CreditInfo::usd("Prepaid credits")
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
fn curl_json(url: &str, headers: &[String]) -> std::result::Result<(u16, String), String> {
    const STATUS_MARK: &str = "\n__POSTIL_HTTP_STATUS__:";
    let mut config = String::new();
    config.push_str(&format!("url = {}\n", curl_quote(url)));
    config.push_str("request = \"GET\"\n");
    for header in headers {
        config.push_str(&format!("header = {}\n", curl_quote(header)));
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

/// As [`run_timed`], with the start of its stderr in the output: `security` says there why it
/// could not read the Keychain.
#[cfg(target_os = "macos")]
fn run_timed_keeping_stderr(cmd: &mut Command, timeout: Duration) -> Result<Output, String> {
    run_timed_as(cmd, None, timeout, true)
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

/// The provider's `message` cut short, and the `command` that mends it unless it names it already.
fn with_command(message: &str, command: &str) -> String {
    let bounded = bounded_provider_text(message);
    if bounded.contains(command) {
        return bounded;
    }

    format!(
        "{} — run `{command}` in a terminal",
        bounded.trim_end_matches('.')
    )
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
mod tests;
