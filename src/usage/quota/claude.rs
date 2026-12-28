//! The Claude probe: reads Claude Code's OAuth sign-in from the Keychain or credentials file
//! (strictly read-only so Postil never rotates or mutates Claude Code's own Keychain entry) and
//! queries the usage endpoint. With a token that is of no use, Claude Code is asked instead.

use std::collections::hash_map::RandomState;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::hash::BuildHasher;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::claude_code::{SIGNED_OUT, ask_claude_code, is_claude_code_signed_in};
use super::{
    CreditInfo, PROBE_TIMEOUT, QuotaReport, QuotaWindow, RATE_LIMIT_CACHE_TTL,
    RATE_LIMIT_MAX_BACKOFF, clamp_percent, curl_json, run_timed_keeping_stderr, title_case,
};
#[cfg(test)]
use super::{QuotaStatus, run_timed};
use crate::sync::lock;
use crate::usage::{hex_nibble, now_secs, parse_rfc3339_secs};

const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
const CLAUDE_KEYCHAIN_SERVICE: &str = "Claude Code-credentials";

/// Per-token cooldown after HTTP 429 from Claude's usage endpoint so automatic polls,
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

fn claude_usage_backoff() -> &'static Mutex<TokenRateLimitBackoff> {
    static BACKOFF: OnceLock<Mutex<TokenRateLimitBackoff>> = OnceLock::new();
    BACKOFF.get_or_init(|| Mutex::new(TokenRateLimitBackoff::default()))
}

fn format_claude_usage_rate_limit(wait: Duration) -> String {
    let mins = wait.as_secs().div_ceil(60).max(1);
    format!("Claude usage endpoint rate-limited (HTTP 429) — retrying automatically in ~{mins} min")
}

/// Claude Code's sign-in, as far as a probe needs it.
struct ClaudeCredentials {
    access_token: String,
    refresh_token: Option<String>,
    expires_at_ms: Option<u64>,
    plan: Option<String>,
}

/// The tokens stay out of what `{:?}` writes: a failed assertion or a log line would print them
/// whole.
impl std::fmt::Debug for ClaudeCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeCredentials")
            .field("access_token", &"…")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "…"))
            .field("expires_at_ms", &self.expires_at_ms)
            .field("plan", &self.plan)
            .finish()
    }
}

pub(super) fn probe_claude(search_path: &OsStr) -> QuotaReport {
    // Strictly read-only: Postil never rotates Claude Code's OAuth refresh token or writes to
    // its Keychain item / credentials file, avoiding cross-process token invalidation.
    let creds = match read_claude_credentials() {
        Ok(Some(creds)) => creds,
        Ok(None) => {
            lock(claude_usage_backoff()).clear();
            if std::env::var_os("ANTHROPIC_API_KEY").is_some_and(|val| !val.is_empty()) {
                return QuotaReport::unavailable("API key mode — no subscription quota window");
            }

            return no_sign_in_report(is_claude_code_signed_in(search_path));
        }
        Err(message) => return QuotaReport::error(message),
    };

    if is_token_past_expiry(creds.expires_at_ms, now_secs()) {
        if creds.refresh_token.is_some() {
            return ask_claude_code(search_path).unwrap_or_else(|why| {
                if why == SIGNED_OUT {
                    return session_expired();
                }

                QuotaReport::error(format!("Claude's usage could not be read: {why}"))
            });
        }

        return session_expired();
    }

    if let Some(report) = claude_usage_report(&creds) {
        return report;
    }
    // HTTP 401: Claude Code may have rotated its access token in the Keychain while our probe
    // was in flight. Re-read credentials once (still strictly read-only) and retry if the token
    // changed.
    if let Ok(Some(fresh)) = read_claude_credentials()
        && fresh.access_token != creds.access_token
        && !is_token_past_expiry(fresh.expires_at_ms, now_secs())
        && let Some(report) = claude_usage_report(&fresh)
    {
        return report;
    }

    ask_claude_code(search_path).unwrap_or_else(|why| {
        if why == SIGNED_OUT {
            return session_expired();
        }

        QuotaReport::error(format!(
            "Claude refused its stored sign-in, and {why}. If this stays, run `claude /login` in a \
             terminal"
        ))
    })
}

/// The report when no subscription's sign-in is stored, by whether Claude Code says that it
/// `is_signed_in`: it works all the same with an API key's helper or on Bedrock, say.
fn no_sign_in_report(is_signed_in: Option<bool>) -> QuotaReport {
    if is_signed_in == Some(true) {
        return QuotaReport::unavailable("No Claude subscription in use — no quota window");
    }

    QuotaReport::signed_out("Not signed in — run `claude /login` in a terminal to sign in")
}

/// The report of a sign-in that only the engineer can renew.
fn session_expired() -> QuotaReport {
    QuotaReport::unavailable_unverified(
        "Claude session expired — run `claude /login` in a terminal, then click Refresh",
    )
    .needing_action()
}

/// What the usage endpoint says of the account `creds` sign in to, or why it could not be
/// asked; `None` when it refuses their access token (HTTP 401). An answer ends the cooldowns
/// its earlier refusals began.
fn claude_usage_report(creds: &ClaudeCredentials) -> Option<QuotaReport> {
    Some(match fetch_claude_usage_checked(&creds.access_token) {
        Ok((200, body)) => {
            lock(claude_usage_backoff()).clear();
            parse_claude_quota(&body, creds.plan.clone())
        }
        Ok((401, _)) => return None,
        // A token from `CLAUDE_CODE_OAUTH_TOKEN` may work and never read usage: nothing to mend.
        Ok((403, _)) if creds.refresh_token.is_none() => {
            QuotaReport::unavailable_unverified("Claude's token cannot read usage (HTTP 403)")
        }
        Ok((status, _)) => claude_usage_status_error(status),
        Err(err) => *err,
    })
}

fn claude_usage_status_error(status: u16) -> QuotaReport {
    match status {
        403 => QuotaReport::unavailable_unverified(
            "Claude account cannot read usage (HTTP 403) — run `claude /login` in a terminal to re-authorize",
        )
        .needing_action(),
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
    curl_json(CLAUDE_USAGE_URL, &headers)
}

fn is_token_past_expiry(expires_at_ms: Option<u64>, now_secs: u64) -> bool {
    let Some(expires_ms) = expires_at_ms else {
        return false;
    };
    expires_ms <= now_secs.saturating_mul(1000)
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
        && let Some(parsed) = parse_claude_credentials(raw)
    {
        return Ok(Some(parsed));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let path = PathBuf::from(home).join(".claude/.credentials.json");
        if let Some(parsed) =
            read_credentials_file(&path)?.and_then(|raw| parse_claude_credentials(&raw))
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

fn parse_claude_credentials(raw: &str) -> Option<ClaudeCredentials> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn claude_backoff_escalates_and_bypasses_when_token_changes() {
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

        let usage_msg = format_claude_usage_rate_limit(Duration::from_secs(250));
        assert!(usage_msg.contains("HTTP 429"));
        assert!(usage_msg.contains("~5 min"));
    }

    #[test]
    fn claude_status_errors_and_an_expired_session_map_retry_after() {
        let forbidden = claude_usage_status_error(403);
        assert_eq!(forbidden.status, QuotaStatus::Unavailable);
        assert_eq!(forbidden.retry_after, None);
        assert!(forbidden.needs_action);

        let limited = claude_usage_status_error(429);
        assert_eq!(limited.status, QuotaStatus::Error);
        assert_eq!(limited.retry_after, Some(RATE_LIMIT_CACHE_TTL));

        let server_err = claude_usage_status_error(503);
        assert_eq!(server_err.status, QuotaStatus::Error);
        assert_eq!(server_err.retry_after, None);
        assert!(!limited.needs_action && !server_err.needs_action);

        assert!(no_sign_in_report(Some(false)).needs_action);
        assert!(no_sign_in_report(None).needs_action);
        assert!(!no_sign_in_report(Some(true)).needs_action);

        let reauth = session_expired();
        assert_eq!(reauth.status, QuotaStatus::Unavailable);
        assert_eq!(reauth.retry_after, None);
        assert!(reauth.needs_action);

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

        let parsed = parse_claude_credentials(&hex).expect("hex-encoded keychain JSON parses");
        assert_eq!(parsed.access_token, "sk-ant-test");
        assert_eq!(parsed.refresh_token.as_deref(), Some("rt-test"));
        assert_eq!(parsed.expires_at_ms, Some(1_795_789_999_000));
        assert_eq!(parsed.plan.as_deref(), Some("Max"));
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
        let creds = ClaudeCredentials {
            access_token: "sk-ant-oat-secret".into(),
            refresh_token: Some("sk-ant-ort-secret".into()),
            expires_at_ms: Some(1),
            plan: Some("max".into()),
        };
        let written = format!("{creds:?}");
        assert!(!written.contains("secret"), "{written}");
        assert!(written.contains("expires_at_ms: Some(1)"), "{written}");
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
    }

    /// What a child prints to stderr is kept for `security`, which says there why it failed, and
    /// dropped for the others.
    #[cfg(target_os = "macos")]
    #[test]
    fn standard_error_is_kept_only_when_asked_for() {
        let mut failing = Command::new("/bin/sh");
        failing.args(["-c", "echo 'denied' >&2; exit 1"]);

        let kept = run_timed_keeping_stderr(&mut failing, PROBE_TIMEOUT).unwrap();
        assert!(!kept.status.success());
        assert_eq!(kept.stderr, b"denied\n");

        let dropped = run_timed(&mut failing, None, PROBE_TIMEOUT).unwrap();
        assert!(dropped.stderr.is_empty(), "curl's stderr is not kept");

        // More than is kept, and more than a pipe holds: the child is not blocked on it.
        let loud = run_timed_keeping_stderr(
            Command::new("/bin/sh").args(["-c", "head -c 200000 /dev/zero >&2; echo done"]),
            PROBE_TIMEOUT,
        )
        .unwrap();
        assert_eq!(loud.stdout, b"done\n");
        assert_eq!(loud.stderr.len(), 16 * 1024);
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
