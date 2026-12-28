//! Claude's quota as Claude Code itself reads it, for when the access token it stored is of no use:
//! `claude -p /usage`, which renews the sign-in as it needs to, starts no turn and costs nothing.

use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;

use super::{
    PROBE_TIMEOUT, QuotaProbeDir, QuotaReport, QuotaWindow, clamp_percent, run_timed, title_case,
};
use crate::agents;
use crate::usage::now_secs;

/// The first Claude Code asked: the one this was checked with (2026-12-27). A command it does not
/// know is a prompt to it, which starts a turn the engineer pays for, so an older one is not asked.
const FIRST_VERSION: [u64; 3] = [2, 1, 358];

/// The limit of the `/usage` run, which takes about 3 s. Longer than a call to the network lasts:
/// Claude Code may renew its sign-in meanwhile, and one killed before it kept the new one could
/// leave the engineer signed out.
pub(super) const USAGE_TIMEOUT: Duration = Duration::from_mins(1);

/// Set once Claude Code took `/usage` for a prompt, as a later one may: it is not asked again.
static TAKES_IT_FOR_A_PROMPT: AtomicBool = AtomicBool::new(false);

/// The account's quota from Claude Code on `search_path`, or why it did not give one.
pub(super) fn ask_claude_code(search_path: &OsStr) -> Result<QuotaReport, String> {
    if TAKES_IT_FOR_A_PROMPT.load(Ordering::Relaxed) {
        return Err(NOT_THE_COMMAND.to_owned());
    }

    let program = agents::find_program("claude", search_path)
        .ok_or("Claude Code (`claude`) is not on PATH")?;
    let folder = QuotaProbeDir::create()
        .map_err(|error| format!("cannot make the probe folder: {error}"))?;
    // The account Claude Code is signed in to is asked about, not an API key's.
    let claude = |args: &[&OsStr], timeout| {
        run_timed(
            Command::new(&program)
                .args(args)
                .current_dir(folder.path())
                .env("PATH", search_path)
                .env_remove("ANTHROPIC_API_KEY"),
            None,
            timeout,
        )
    };

    let version = claude(&["--version".as_ref()], PROBE_TIMEOUT)?;
    if !is_new_enough(&String::from_utf8_lossy(&version.stdout)) {
        return Err("this Claude Code is too old to be asked: update it".to_owned());
    }

    let log = folder.path().join("debug.txt");
    let mut args: Vec<&OsStr> = ["-p", "/usage", "--safe-mode", "--no-session-persistence"]
        .map(OsStr::new)
        .to_vec();
    args.extend(["--output-format", "json", "--debug-file"].map(OsStr::new));
    args.push(log.as_os_str());
    let output = claude(&args, USAGE_TIMEOUT)?;
    if !output.status.success() {
        return Err("Claude Code could not read it".to_owned());
    }

    let read = parse_usage(
        &String::from_utf8_lossy(&output.stdout),
        &read_log(&log),
        now_secs(),
    );
    if read.as_ref().is_err_and(|why| why == NOT_THE_COMMAND) {
        TAKES_IT_FOR_A_PROMPT.store(true, Ordering::Relaxed);
    }

    read
}

/// Why an answer that is not of the command itself is no reading.
const NOT_THE_COMMAND: &str = "this Claude Code does not know `/usage`";

/// Why there is no reading when Claude Code has no sign-in it can use.
pub(super) const SIGNED_OUT: &str = "Claude Code is signed out";

/// Whether an answer without limits is for want of a sign-in, by its `log`: Claude Code then never
/// asks the endpoint (seen with 2.1.358, 2026-12-28), or is refused. Offline it does ask, so that
/// is not taken for a sign-out, nor is a log that could not be read.
fn is_signed_out(log: &str) -> bool {
    !log.trim().is_empty()
        && (!log.contains("fetchUtilization") || log.contains("fetchUtilization: 401"))
}

/// What Claude Code logged, or nothing when it cannot be read: its answer then counts as saved.
fn read_log(log: &Path) -> String {
    fs::read(log).map_or_default(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// Whether `printed` (`2.1.358 (Claude Code)`) is [`FIRST_VERSION`] or later.
fn is_new_enough(printed: &str) -> bool {
    let numbers: Option<Vec<u64>> = printed.split_whitespace().next().and_then(|version| {
        let parts = version.split(['.', '-']).take(3);
        parts.map(|part| part.parse().ok()).collect()
    });

    numbers.is_some_and(|numbers| numbers.len() == 3 && numbers[..] >= FIRST_VERSION[..])
}

/// The quota in the `/usage` answer `printed`, as of when Claude Code read it, which only its `log`
/// tells: when it cannot reach Anthropic it prints numbers it saved, and does not say so.
fn parse_usage(printed: &str, log: &str, now: u64) -> Result<QuotaReport, String> {
    let answer: Value = serde_json::from_str(printed.trim())
        .map_err(|_| "unreadable reply from Claude Code".to_owned())?;
    // With other settings the whole session is printed, its result last.
    let result = answer
        .as_array()
        .and_then(|all| all.last())
        .unwrap_or(&answer);
    let is_usage = result.get("local_command").and_then(Value::as_str) == Some("usage");
    let text = result.get("result").and_then(Value::as_str);
    let Some(text) = text else {
        return Err("unreadable reply from Claude Code".to_owned());
    };
    if !is_usage {
        return Err(NOT_THE_COMMAND.to_owned());
    }

    let windows: Vec<QuotaWindow> = text.lines().filter_map(window_of).collect();
    if windows.is_empty() {
        if is_signed_out(log) {
            return Err(SIGNED_OUT.to_owned());
        }

        return Err(
            "Claude Code gave no limits: if you are signed out, run `claude /login` in a terminal"
                .to_owned(),
        );
    }

    let age = age_of(log).ok_or("Claude Code could not reach Anthropic")?;
    let mut report = QuotaReport::ok(None, windows, None);
    report.fetched_at = Some(now.saturating_sub(age));

    Ok(report)
}

/// How many seconds ago Claude Code read the numbers it printed, as its debug `log` says: just
/// now, or from a snapshot of a given age. `None` when it says neither.
fn age_of(log: &str) -> Option<u64> {
    log.lines().rev().find_map(|line| {
        if line.contains("fetchUtilization: 200") {
            return Some(0);
        }

        let (_, rest) = line.split_once("answered from a snapshot ")?;

        rest.split_once("s old")?.0.parse().ok()
    })
}

/// The window a line of `/usage` tells of, as `Current week (all models): 56% used · resets Dec 30
/// at 4am (Europe/Athens)`; `None` for any other line.
fn window_of(line: &str) -> Option<QuotaWindow> {
    let (name, rest) = line.trim().strip_prefix("Current ")?.split_once(": ")?;
    let (percent, after) = rest.split_once("% used")?;
    let (label, short_label, model) = match name {
        "session" => ("5-hour session".to_owned(), Some("5h"), None),
        "week (all models)" => ("7-day all models".to_owned(), Some("wk"), None),
        _ => {
            let model = name.strip_prefix("week (")?.strip_suffix(')')?;

            (
                format!("7-day {}", title_case(model)),
                None,
                Some(model.to_lowercase()),
            )
        }
    };
    // In the engineer's own time zone, which the words need not name.
    let resets = after.trim_start_matches([' ', '·']);
    let resets = resets.split(" (").next().unwrap_or(resets).trim();

    Some(QuotaWindow {
        label,
        short_label: short_label.map(str::to_owned),
        model,
        used_percent: clamp_percent(percent.trim().parse().ok()?),
        resets_at: None,
        detail: resets.starts_with("resets ").then(|| resets.to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE: &str = "2026-12-27T20:16:58.266Z [DEBUG] fetchUtilization: 200 after 1 attempt(s)";

    fn printed(text: &str) -> String {
        serde_json::json!({ "type": "result", "local_command": "usage", "result": text })
            .to_string()
    }

    fn answer() -> String {
        printed(
            "You are currently using your subscription\n\n\
             Current session: 12% used · resets 11:30pm (Europe/Athens)\n\
             Current week (all models): 56% used · resets Dec 30 at 4am (Europe/Athens)\n\
             Current week (Fable): 2.5% used\n\nLast 24h · 3015 requests\n  96%  Check",
        )
    }

    #[test]
    fn the_limits_claude_code_prints_are_read_with_when_they_reset() {
        let report = parse_usage(&answer(), LIVE, 1_000).unwrap();
        let read: Vec<_> = report
            .windows
            .iter()
            .map(|w| {
                (
                    w.label.as_str(),
                    w.short_label.as_deref(),
                    w.detail.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            read,
            [
                ("5-hour session", Some("5h"), Some("resets 11:30pm")),
                ("7-day all models", Some("wk"), Some("resets Dec 30 at 4am")),
                ("7-day Fable", None, None),
            ]
        );
        assert!((report.windows[2].used_percent - 2.5).abs() < 1e-6);
        assert_eq!(report.windows[2].model.as_deref(), Some("fable"));
        assert_eq!(report.fetched_at, Some(1_000));
    }

    /// Offline it prints the numbers it saved as if they were new: only its log tells.
    #[test]
    fn numbers_claude_code_saved_are_as_old_as_its_log_says_or_refused() {
        let saved = "Usage read answered from a snapshot 38s old; endpoint not asked";
        let report = parse_usage(&answer(), saved, 1_000).unwrap();
        assert_eq!(report.fetched_at, Some(962));

        for log in ["", "fetchUtilization: GET /api/oauth/usage (attempt 1)"] {
            let why = parse_usage(&answer(), log, 1_000).unwrap_err();
            assert_eq!(why, "Claude Code could not reach Anthropic");
        }
    }

    #[test]
    fn an_answer_without_limits_or_of_a_turn_is_no_reading() {
        let none = printed("Estimated cost: $0.0000");
        let signed_out = "[Bootstrap] Skipped: no usable OAuth, WIF, or API key";
        for log in [signed_out, "fetchUtilization: 401"] {
            assert_eq!(parse_usage(&none, log, 1).unwrap_err(), SIGNED_OUT, "{log}");
        }
        // Offline, or with no log to tell by, it may still be signed in.
        let offline = "fetchUtilization: GET /api/oauth/usage (attempt 1)";
        for log in [LIVE, offline, ""] {
            let why = parse_usage(&none, log, 1).unwrap_err();
            assert!(why.contains("`claude /login`"), "{why}");
        }

        let turn = r#"{"type":"result","result":"Current session: 1% used"}"#;
        assert_eq!(parse_usage(turn, LIVE, 1).unwrap_err(), NOT_THE_COMMAND);
        for text in ["not JSON", "[]"] {
            assert!(parse_usage(text, LIVE, 1).is_err(), "{text}");
        }
    }

    /// Asked of a stand-in: an old one is never given the command, which it would take as a prompt.
    #[test]
    fn claude_code_is_asked_for_its_version_first() {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = crate::testing::TempDir::new("claude-code-usage");
        let program = dir.path().join("claude");
        let asked = dir.path().join("asked");
        let install = |version: &str| {
            let script = format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '{version} (Claude Code)'; exit; fi\n\
                 echo \"$2\" >> '{}'\nfor log; do :; done\necho '{LIVE}' > \"$log\"\n\
                 cat <<'END'\n{}\nEND\n",
                asked.display(),
                answer(),
            );
            fs::write(&program, script).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        };
        let path =
            std::env::join_paths([dir.path(), "/usr/bin".as_ref(), "/bin".as_ref()]).unwrap();

        install("2.1.300");
        let why = ask_claude_code(&path).unwrap_err();
        assert!(why.contains("too old"), "{why}");
        assert!(!asked.exists());

        install("2.1.358");
        assert_eq!(ask_claude_code(&path).unwrap().windows.len(), 3);
        assert_eq!(fs::read_to_string(&asked).unwrap(), "/usage\n");
    }

    #[test]
    fn only_a_claude_code_known_to_take_the_command_is_asked() {
        for new in [
            "2.1.358 (Claude Code)",
            "2.1.400",
            "2.2.0-beta.1 (x)",
            "3.0.0\n",
        ] {
            assert!(is_new_enough(new), "{new}");
        }
        for old in ["2.1.357 (Claude Code)", "1.9.999", "2.1", "claude", ""] {
            assert!(!is_new_enough(old), "{old}");
        }
    }
}
