//! The Claude probe: its OAuth sign-in, read from and written back to the Keychain or the
//! credentials file, refreshed when it expires, and the usage endpoint it is shown to.

use std::collections::hash_map::RandomState;
use std::fs::{self, File};
use std::hash::BuildHasher;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{
    CreditInfo, PROBE_TIMEOUT, QuotaReport, QuotaStatus, QuotaWindow, RATE_LIMIT_CACHE_TTL,
    RATE_LIMIT_MAX_BACKOFF, clamp_percent, curl_json, curl_quote, run_timed,
    run_timed_keeping_stderr, title_case,
};
use crate::sync::lock;
use crate::usage::{hex_nibble, now_secs, parse_rfc3339_secs};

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

pub(super) fn probe_claude() -> QuotaReport {
    let mut creds = match read_claude_credentials() {
        Ok(Some(mut creds)) => {
            take_up_unsaved_sign_in(unsaved_sign_in(), &mut creds, |creds| {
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
                let report = claude_usage_report(&creds)
                    .unwrap_or_else(|| QuotaReport::rate_limited(message, retry_after));
                return preserve_retry_after(report, retry_after);
            }
            Err(outcome @ RefreshOutcome::Transient(_)) => {
                // A token past its expiry is refused for certain: the call is not made, which
                // a sign-in too large to refresh would otherwise repeat at every probe.
                if is_token_past_expiry(creds.expires_at_ms, now) {
                    return outcome.into_report();
                }
                // Fall through and try the current token anyway; if it also fails with 401,
                // surface the transient refresh error rather than falsely claiming reauth.
                return claude_usage_report(&creds).unwrap_or_else(|| outcome.into_report());
            }
        }
    }

    if let Some(report) = claude_usage_report(&creds) {
        return report;
    }
    // Refused: a token not refreshed just now may only have expired early.
    if refreshed || creds.refresh_token.is_none() {
        return RefreshOutcome::ReauthRequired.into_report();
    }
    match try_refresh_claude_credentials(&mut creds) {
        Ok(()) => claude_usage_report(&creds)
            .unwrap_or_else(|| RefreshOutcome::ReauthRequired.into_report()),
        Err(outcome) => outcome.into_report(),
    }
}

/// What the usage endpoint says of the account `creds` sign in to, or why it could not be
/// asked; `None` when it refuses their access token (HTTP 401). An answer ends the cooldowns
/// its earlier refusals began.
fn claude_usage_report(creds: &ClaudeCredentials) -> Option<QuotaReport> {
    Some(match fetch_claude_usage_checked(&creds.access_token) {
        Ok((200, body)) => {
            clear_claude_backoffs();
            parse_claude_quota(&body, creds.plan.clone())
        }
        Ok((401, _)) => return None,
        Ok((status, _)) => claude_usage_status_error(status),
        Err(err) => *err,
    })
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
    refresh_unless_refreshed(
        creds,
        read_claude_credentials_effective,
        refresh_claude_credentials,
    )
}

/// Reads stored Claude credentials, overlaying any unsaved in-memory rotated token whose
/// `replaced` token still matches the store. Prevents concurrent probes from re-spending a
/// revoked token or reverting to it after a failed Keychain write.
fn read_claude_credentials_effective() -> Result<Option<ClaudeCredentials>, String> {
    let stored = read_claude_credentials()?;
    let Some(stored) = stored else {
        return Ok(None);
    };
    let unsaved = lock(unsaved_sign_in());
    if let Some((replaced, refreshed)) = unsaved.as_ref()
        && stored.refresh_token.as_deref() == Some(replaced.as_str())
    {
        return Ok(Some(refreshed.clone()));
    }
    Ok(Some(stored))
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
    if let Some(why) = unsavable_after_refresh(creds) {
        return Err(RefreshOutcome::Transient(why));
    }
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
            let prev_refresh_token = creds.refresh_token.clone();
            let replaced = {
                let unsaved = lock(unsaved_sign_in());
                stored_token(unsaved.as_ref(), creds)
            };
            apply_claude_refresh(creds, &refreshed);
            // Written back so Claude Code and later probes share the rotated refresh token. The
            // old one is spent: when the write fails, the new sign-in is kept here until it is
            // saved, or the next probe would refresh with a token the server has revoked. Run
            // the potentially blocking Keychain subprocess outside `unsaved_sign_in()`.
            let persisted = persist_claude_credentials(creds).is_ok();
            let mut unsaved = lock(unsaved_sign_in());
            if persisted {
                if let Some(ref replaced) = replaced
                    && unsaved.as_ref().is_some_and(|(stored, held)| {
                        stored == replaced
                            && (held.refresh_token == prev_refresh_token
                                || held.refresh_token == creds.refresh_token)
                    })
                {
                    *unsaved = None;
                }
            } else if let Some(replaced) = replaced {
                *unsaved = Some((replaced, creds.clone()));
            }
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

/// Takes the refreshed sign-in kept in `mutex` in place of `creds`, read from the store, when
/// the store still holds the refresh token that refresh replaced, and tries to save it again;
/// `save` says whether it was saved, and a sign-in that was not stays kept. A store holding
/// anything else (a new login, or Claude Code's own refresh) is newer, and the unsaved sign-in
/// is let go. Returns whether `creds` were replaced. `mutex` is not held while `save` runs: it
/// may wait on a Keychain subprocess.
fn take_up_unsaved_sign_in(
    mutex: &Mutex<Option<(String, ClaudeCredentials)>>,
    creds: &mut ClaudeCredentials,
    save: impl FnOnce(&ClaudeCredentials) -> bool,
) -> bool {
    let matching = {
        let mut unsaved = lock(mutex);
        match unsaved.as_ref() {
            Some((replaced, refreshed))
                if creds.refresh_token.as_deref() == Some(replaced.as_str()) =>
            {
                Some((replaced.clone(), refreshed.clone()))
            }
            Some(_) => {
                *unsaved = None;
                None
            }
            None => None,
        }
    };
    let Some((replaced, refreshed)) = matching else {
        return false;
    };
    *creds = refreshed;
    if save(creds) {
        let mut unsaved = lock(mutex);
        if unsaved.as_ref().is_some_and(|(stored, held)| {
            stored == &replaced && held.refresh_token == creds.refresh_token
        }) {
            *unsaved = None;
        }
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
    QuotaReport::ok(plan, windows, credits)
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
        Command::new("/usr/bin/security").args(["find-generic-password", "-s", service, "-w"]),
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
        Command::new("/usr/bin/security").args(["find-generic-password", "-s", service]),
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

/// The longest command `security -i` takes whole, in bytes without its newline. It reads each
/// line into a buffer of 4096 bytes and runs a longer one cut there, as two commands, and it
/// takes a quote the cut left open as closed: the first would write the secret cut short over
/// the item (measured with `help` on macOS 27.2, 2026-12-10: 4095 bytes ran whole, 4096 did not).
const MAX_SECURITY_COMMAND_BYTES: usize = 4095;

/// How much longer a refreshed sign-in may be than the one it replaces and still be known to
/// fit [`MAX_SECURITY_COMMAND_BYTES`] before the refresh is made. Arbitrary: the tokens and the
/// expiry time are replaced by others of about their length.
const REFRESH_GROWTH_BYTES: usize = 256;

/// The `security -i` command, without its newline, that writes `secret` to the generic password
/// item of `service`, under `account` or else the user's name.
///
/// # Errors
///
/// Says so when the command is longer than [`MAX_SECURITY_COMMAND_BYTES`]: `security` would
/// write a part of the secret.
fn keychain_write_command(
    service: &str,
    account: Option<&str>,
    secret: &str,
) -> Result<String, String> {
    let fallback_user = std::env::var("USER").unwrap_or_default();
    let acct = account.unwrap_or(fallback_user.as_str());
    let mut cmd = format!("add-generic-password -U -s {}", curl_quote(service));
    if !acct.is_empty() {
        cmd.push_str(&format!(" -a {}", curl_quote(acct)));
    }
    cmd.push_str(&format!(" -w {}", curl_quote(secret)));
    if cmd.len() > MAX_SECURITY_COMMAND_BYTES {
        return Err(format!(
            "the sign-in is too long for `security -i` to write whole ({} bytes of at most \
             {MAX_SECURITY_COMMAND_BYTES})",
            cmd.len()
        ));
    }
    Ok(cmd)
}

/// Why `creds`, once refreshed, could not be written back to the Keychain item they were read
/// from, when that is known before the refresh: `None` when they fit, or come from elsewhere.
/// Asked before the refresh token is spent, since a rotated token that cannot be saved signs
/// Claude Code out.
fn unsavable_after_refresh(creds: &ClaudeCredentials) -> Option<String> {
    let ClaudeCredentialSource::Keychain { service, account } = &creds.source else {
        return None;
    };
    let serialized = serde_json::to_string(&creds.raw_json).ok()?;
    let fits = keychain_write_command(service, account.as_deref(), &serialized)
        .is_ok_and(|cmd| cmd.len() + REFRESH_GROWTH_BYTES <= MAX_SECURITY_COMMAND_BYTES);
    (!fits).then(|| {
        "Claude's sign-in is too large for Postil to save after a refresh — run `claude` in a \
         terminal to refresh it"
            .to_owned()
    })
}

/// Updates a generic password secret in macOS Keychain via `security -i` over stdin so the
/// token payload never appears in process arguments.
#[cfg(target_os = "macos")]
fn write_keychain_secret(service: &str, account: Option<&str>, secret: &str) -> Result<(), String> {
    let mut cmd = keychain_write_command(service, account, secret)?;
    cmd.push('\n');
    let output = run_timed_keeping_stderr(
        Command::new("/usr/bin/security").arg("-i"),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// [`take_up_unsaved_sign_in`] on the unsaved sign-in in `slot`, which holds what is kept
    /// after it.
    fn take_up(
        slot: &mut Option<(String, ClaudeCredentials)>,
        creds: &mut ClaudeCredentials,
        save: impl FnOnce(&ClaudeCredentials) -> bool,
    ) -> bool {
        let kept = Mutex::new(slot.take());
        let taken = take_up_unsaved_sign_in(&kept, creds, save);
        *slot = kept.into_inner().expect("no holder of the lock panicked");
        taken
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
        assert!(!take_up(&mut None, &mut held, |_| panic!("saved")));
        assert_eq!(held.access_token, "at-old");

        // The store still holds the spent token: the kept sign-in replaces it and is saved.
        let mut slot = unsaved();
        let mut held = creds("rt-spent", "at-old");
        assert!(take_up(&mut slot, &mut held, |c| {
            c.access_token == "at-rotated"
        }));
        assert_eq!(held.access_token, "at-rotated");
        assert!(slot.is_none());

        // Saving fails again: it is kept for the next probe.
        let mut slot = unsaved();
        let mut held = creds("rt-spent", "at-old");
        assert!(take_up(&mut slot, &mut held, |_| false));
        assert_eq!(held.access_token, "at-rotated");
        assert_eq!(
            slot.map(|(replaced, _)| replaced).as_deref(),
            Some("rt-spent")
        );

        // The store holds another sign-in (a new login): that is newer, and the kept one goes.
        let mut slot = unsaved();
        let mut held = creds("rt-login", "at-login");
        assert!(!take_up(&mut slot, &mut held, |_| panic!("saved")));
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
        assert!(take_up(&mut slot, &mut held, |_| true));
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
            ]);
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

    /// `security -i` runs a command past 4095 bytes cut there, which would write a part of the
    /// secret over the item: such a sign-in is not written, and one that could not be written
    /// back is not refreshed, since its rotated token would be lost.
    #[test]
    fn a_sign_in_too_long_for_security_is_neither_written_cut_short_nor_refreshed() {
        let raw = |len: usize| Value::String("x".repeat(len));
        let command = |len: usize| keychain_write_command("svc", Some("me"), &raw(len).to_string());
        let room = MAX_SECURITY_COMMAND_BYTES - command(0).unwrap().len();
        let longest = command(room).unwrap();
        assert_eq!(longest.len(), MAX_SECURITY_COMMAND_BYTES);
        assert!(
            longest.starts_with(r#"add-generic-password -U -s "svc" -a "me" -w "\"x"#),
            "{}",
            &longest[..60]
        );
        let refused = command(room + 1).unwrap_err();
        assert!(refused.contains("4096 bytes of at most 4095"), "{refused}");

        let creds = |len: usize, source: ClaudeCredentialSource| ClaudeCredentials {
            access_token: "at".to_owned(),
            refresh_token: Some("rt".to_owned()),
            expires_at_ms: Some(0),
            plan: None,
            raw_json: raw(len),
            source,
        };
        let keychain = || ClaudeCredentialSource::Keychain {
            service: "svc",
            account: Some("me".to_owned()),
        };
        let fits = room - REFRESH_GROWTH_BYTES;
        assert_eq!(unsavable_after_refresh(&creds(fits, keychain())), None);
        assert!(unsavable_after_refresh(&creds(fits + 1, keychain())).is_some());
        // A file takes any length.
        let file = ClaudeCredentialSource::File(PathBuf::from("/nowhere"));
        assert_eq!(unsavable_after_refresh(&creds(room + 1, file)), None);

        // Refused before the request is made: the refresh token is not spent.
        let mut held = creds(room + 1, keychain());
        let Err(RefreshOutcome::Transient(why)) = refresh_claude_credentials(&mut held) else {
            panic!("a sign-in that cannot be saved was refreshed");
        };
        assert!(why.contains("too large"), "{why}");
        assert_eq!(held.access_token, "at");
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
}
