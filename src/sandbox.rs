//! macOS Seatbelt (`sandbox-exec`) containment for untrusted agent checkouts.
//!
//! When Postil launches a coding agent in an untrusted checkout (such as a GitHub pull request
//! worktree), the agent binary itself runs outside ACP's permission callbacks during startup
//! and tool execution. Wrapping the child process in `sandbox-exec` adds an OS-level boundary
//! that blocks reading sensitive user credentials (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`,
//! `~/.config/gh`, `~/.netrc`, `~/.docker/config.json`) and restricts filesystem writes to the
//! worktree, temporary folders, and agent runtime caches.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

/// Path to macOS's built-in Seatbelt wrapper binary.
#[cfg(all(target_os = "macos", not(test)))]
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Sensitive paths under `$HOME` that an untrusted agent checkout must never read.
const DENIED_HOME_READS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".config/gh",
    ".netrc",
    ".docker/config.json",
];

/// Runtime config and cache folders under `$HOME` that coding agents (Claude, Codex, Grok,
/// Antigravity, Node/npx) need to write session state or package caches into.
const ALLOWED_HOME_WRITES: &[&str] = &[
    ".claude",
    ".codex",
    ".grok",
    ".gemini",
    ".npm",
    ".cache",
    "Library/Caches",
];

/// Builds a `Command` that executes `program` with `args`, wrapping it in macOS Seatbelt
/// (`sandbox-exec`) when `untrusted_checkout` is true, `/usr/bin/sandbox-exec` exists, and
/// sandboxing is not disabled (`POSTIL_NO_SANDBOX` or `#[cfg(test)]`).
pub(crate) fn agent_command<I, S>(
    program: &Path,
    args: I,
    cwd: &Path,
    untrusted_checkout: bool,
) -> Command
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    #[cfg(all(target_os = "macos", not(test)))]
    if untrusted_checkout
        && std::env::var_os("POSTIL_NO_SANDBOX").is_none()
        && Path::new(SANDBOX_EXEC).is_file()
    {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(std::path::PathBuf::from);
        let tmpdir = std::env::var_os("TMPDIR")
            .filter(|t| !t.is_empty())
            .map(std::path::PathBuf::from);
        let profile = build_profile(cwd, home.as_deref(), tmpdir.as_deref());
        let mut command = Command::new(SANDBOX_EXEC);
        command.arg("-p").arg(profile).arg("--").arg(program);
        command.args(args);
        return command;
    }

    #[cfg(not(all(target_os = "macos", not(test))))]
    let _ = (cwd, untrusted_checkout);

    let mut command = Command::new(program);
    command.args(args);
    command
}

/// Generates a macOS Seatbelt (SBPL) profile for running an agent in `worktree`.
///
/// Policy:
/// - Default allow for reads, Mach IPC, dyld shared cache, and network (agents call LLM APIs),
/// - Explicitly deny reading credential stores under `home`,
/// - Deny all filesystem writes except `worktree`, temporary directories, `/dev`, and agent
///   runtime cache folders under `home`.
#[cfg(any(target_os = "macos", test))]
fn build_profile(worktree: &Path, home: Option<&Path>, tmpdir: Option<&Path>) -> String {
    let mut lines = vec![
        "(version 1)".to_owned(),
        "(allow default)".to_owned(),
        // Block filesystem writes everywhere first, then carve out worktree + temp + caches.
        "(deny file-write* (subpath \"/\"))".to_owned(),
        "(allow file-write* (subpath \"/dev\"))".to_owned(),
        "(allow file-write* (subpath \"/tmp\"))".to_owned(),
        "(allow file-write* (subpath \"/private/tmp\"))".to_owned(),
        "(allow file-write* (subpath \"/private/var/folders\"))".to_owned(),
        format!(
            "(allow file-write* (subpath \"{}\"))",
            sbpl_escape(&canonical_or_raw(worktree))
        ),
    ];

    if let Some(tmp) = tmpdir {
        lines.push(format!(
            "(allow file-write* (subpath \"{}\"))",
            sbpl_escape(&canonical_or_raw(tmp))
        ));
    }

    if let Some(home) = home {
        let home_real = canonical_or_raw(home);
        for rel in ALLOWED_HOME_WRITES {
            let full = Path::new(&home_real).join(rel);
            lines.push(format!(
                "(allow file-write* (subpath \"{}\"))",
                sbpl_escape(&full.to_string_lossy())
            ));
        }
        // Deny credential reads after all allow rules so Seatbelt's last-match precedence wins.
        for rel in DENIED_HOME_READS {
            let full = Path::new(&home_real).join(rel);
            lines.push(format!(
                "(deny file-read* (subpath \"{}\"))",
                sbpl_escape(&full.to_string_lossy())
            ));
        }
    }

    lines.join("\n")
}

#[cfg(any(target_os = "macos", test))]
fn canonical_or_raw(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned()
}

/// Escapes `\` and `"` for Seatbelt SBPL double-quoted string literals.
#[cfg(any(target_os = "macos", test))]
fn sbpl_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' | '\0' => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seatbelt_profile_denies_credentials_and_restricts_writes_to_worktree() {
        let profile = build_profile(
            Path::new("/Users/dev/.postil/worktrees/pr-42"),
            Some(Path::new("/Users/dev")),
            Some(Path::new("/var/folders/ab/tmp")),
        );
        assert!(profile.starts_with("(version 1)\n(allow default)\n"));
        assert!(profile.contains("(deny file-write* (subpath \"/\"))"));
        assert!(
            profile
                .contains("(allow file-write* (subpath \"/Users/dev/.postil/worktrees/pr-42\"))")
        );
        assert!(profile.contains("(deny file-read* (subpath \"/Users/dev/.ssh\"))"));
        assert!(profile.contains("(deny file-read* (subpath \"/Users/dev/.aws\"))"));
        assert!(profile.contains("(deny file-read* (subpath \"/Users/dev/.config/gh\"))"));
    }

    #[test]
    fn sbpl_escape_handles_quotes_backslashes_and_control_chars() {
        assert_eq!(sbpl_escape("a\"b\\c\nd"), "a\\\"b\\\\cd");
    }
}
