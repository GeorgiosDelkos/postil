//! macOS Seatbelt (`sandbox-exec`) containment for untrusted agent checkouts.
//!
//! When Postil launches a coding agent in an untrusted checkout (such as a GitHub pull request
//! worktree), the agent binary itself runs outside ACP's permission callbacks during startup
//! and tool execution. Wrapping the child process in `sandbox-exec` adds an OS-level boundary
//! that blocks reading sensitive user credentials (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`,
//! `~/.config/gh`, `~/.netrc`, `~/.docker/config.json`), denies writing persistent agent hook
//! or MCP configuration files under `$HOME`, and restricts filesystem writes to the worktree
//! (including its linked git worktree metadata, excluding hooks/config), temporary folders, and
//! agent runtime caches.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Path to macOS's built-in Seatbelt wrapper binary.
#[cfg(all(target_os = "macos", not(test)))]
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Sensitive directories under `$HOME` that an untrusted agent checkout must never read.
#[cfg(any(target_os = "macos", test))]
const DENIED_HOME_READ_DIRS: &[&str] = &[".ssh", ".aws", ".gnupg", ".kube", ".config/gh"];

/// Sensitive single files under `$HOME` that an untrusted agent checkout must never read.
#[cfg(any(target_os = "macos", test))]
const DENIED_HOME_READ_FILES: &[&str] = &[".netrc", ".docker/config.json"];

/// Runtime cache/session folders under `$HOME` that coding agents (Claude, Codex, Grok,
/// Antigravity, Node/npx) need to write ephemeral session state or package caches into.
#[cfg(any(target_os = "macos", test))]
const ALLOWED_HOME_WRITES: &[&str] = &[
    ".claude",
    ".codex",
    ".grok",
    ".gemini",
    ".npm",
    ".cache",
    "Library/Caches",
];

/// Persistent agent configuration files under `$HOME` whose writes are denied AFTER
/// [`ALLOWED_HOME_WRITES`] so a malicious PR agent cannot plant hooks or MCP servers that would
/// execute unsandboxed on the next trusted run.
#[cfg(any(target_os = "macos", test))]
const DENIED_HOME_CONFIG_FILES: &[&str] = &[
    ".claude.json",
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".codex/config.toml",
    ".gemini/settings.json",
    ".grok/settings.json",
    ".grok/user-settings.json",
];

/// Persistent agent hook/plugin directories under `$HOME` denied for writes after
/// [`ALLOWED_HOME_WRITES`].
#[cfg(any(target_os = "macos", test))]
const DENIED_HOME_CONFIG_DIRS: &[&str] = &[".claude/hooks", ".claude/commands", ".claude/agents"];

/// Containment mode for [`agent_command`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SandboxMode {
    /// No Seatbelt wrapper (trusted local runs).
    None,
    /// Untrusted PR worktree: blocks credential reads and persistent home config writes, while
    /// allowing writes to `cwd` (and linked worktree git metadata excluding hooks/config).
    UntrustedWorktree,
    /// Strictly read-only repository inspection (background Hub issue evaluation): blocks
    /// credential reads, persistent home config writes, and all writes to `cwd` and git metadata.
    ReadOnly,
}

impl SandboxMode {
    /// Selects `UntrustedWorktree` when `untrusted` is true and `None` otherwise.
    pub(crate) const fn for_untrusted(untrusted: bool) -> Self {
        if untrusted {
            Self::UntrustedWorktree
        } else {
            Self::None
        }
    }
}

/// Builds a `Command` that executes `program` with `args`, wrapping it in macOS Seatbelt
/// (`sandbox-exec`) when `mode != SandboxMode::None`, `/usr/bin/sandbox-exec` exists, and
/// sandboxing is not disabled (`POSTIL_NO_SANDBOX` or `#[cfg(test)]`).
pub(crate) fn agent_command<I, S>(program: &Path, args: I, cwd: &Path, mode: SandboxMode) -> Command
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    #[cfg(all(target_os = "macos", not(test)))]
    if mode != SandboxMode::None
        && std::env::var_os("POSTIL_NO_SANDBOX").is_none()
        && Path::new(SANDBOX_EXEC).is_file()
    {
        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from);
        let tmpdir = std::env::var_os("TMPDIR")
            .filter(|t| !t.is_empty())
            .map(PathBuf::from);
        let profile = build_profile(
            cwd,
            home.as_deref(),
            tmpdir.as_deref(),
            mode == SandboxMode::ReadOnly,
        );
        let mut command = Command::new(SANDBOX_EXEC);
        command.arg("-p").arg(profile).arg("--").arg(program);
        command.args(args);
        return command;
    }

    #[cfg(not(all(target_os = "macos", not(test))))]
    let _ = (cwd, mode);

    let mut command = Command::new(program);
    command.args(args);
    command
}

/// Generates a macOS Seatbelt (SBPL) profile for running an agent in `worktree`.
///
/// Policy (Seatbelt applies last-match precedence):
/// - Default allow for reads, Mach IPC, dyld shared cache, and network (agents call LLM APIs),
/// - Deny all filesystem writes except temporary directories, `/dev`, agent runtime caches under
///   `home`, and — unless `read_only_worktree` is true — `worktree` and linked worktree git
///   metadata (excluding hooks/config). When `read_only_worktree` is true, `worktree` is
///   explicitly denied even if it lives under `/tmp` or `tmpdir`,
/// - Explicitly deny writing persistent agent config/hook paths under `home`,
/// - Explicitly deny reading credential stores under `home` (both raw and canonicalized paths to
///   block symlink bypasses).
#[cfg(any(target_os = "macos", test))]
fn build_profile(
    worktree: &Path,
    home: Option<&Path>,
    tmpdir: Option<&Path>,
    read_only_worktree: bool,
) -> String {
    let mut lines = vec![
        "(version 1)".to_owned(),
        "(allow default)".to_owned(),
        // Block filesystem writes everywhere first, then carve out permitted paths.
        "(deny file-write* (subpath \"/\"))".to_owned(),
        "(allow file-write* (subpath \"/dev\"))".to_owned(),
        "(allow file-write* (subpath \"/tmp\"))".to_owned(),
        "(allow file-write* (subpath \"/private/tmp\"))".to_owned(),
        "(allow file-write* (subpath \"/private/var/folders\"))".to_owned(),
    ];

    if !read_only_worktree {
        lines.push(format!(
            "(allow file-write* (subpath \"{}\"))",
            sbpl_escape(&canonical_or_raw(worktree))
        ));

        // If `worktree` is a linked git worktree, allow git index/object/ref updates while keeping
        // repository hooks and config immutable so a malicious agent cannot plant git hooks.
        if let Some((gitdir, commondir)) = linked_worktree_git_dirs(worktree) {
            lines.push(format!(
                "(allow file-write* (subpath \"{}\"))",
                sbpl_escape(&canonical_or_raw(&gitdir))
            ));
            if let Some(common) = &commondir {
                let common_real = canonical_or_raw(common);
                for sub in ["objects", "refs", "logs"] {
                    let target = Path::new(&common_real).join(sub);
                    lines.push(format!(
                        "(allow file-write* (subpath \"{}\"))",
                        sbpl_escape(&target.to_string_lossy())
                    ));
                }
                for file in ["packed-refs", "packed-refs.lock"] {
                    let target = Path::new(&common_real).join(file);
                    lines.push(format!(
                        "(allow file-write* (literal \"{}\"))",
                        sbpl_escape(&target.to_string_lossy())
                    ));
                }
                push_deny_rule(&mut lines, "file-write*", "subpath", &common.join("hooks"));
                push_deny_rule(&mut lines, "file-write*", "literal", &common.join("config"));
            }
            push_deny_rule(&mut lines, "file-write*", "subpath", &gitdir.join("hooks"));
            push_deny_rule(&mut lines, "file-write*", "literal", &gitdir.join("config"));
        }
    }

    if let Some(tmp) = tmpdir {
        lines.push(format!(
            "(allow file-write* (subpath \"{}\"))",
            sbpl_escape(&canonical_or_raw(tmp))
        ));
    }

    if read_only_worktree {
        // Re-deny writes to the repository after `/tmp` and `tmpdir` allow rules so even a repo
        // checked out inside a temporary directory stays strictly read-only.
        push_deny_rule(&mut lines, "file-write*", "subpath", worktree);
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
        // Re-deny persistent agent config/hook files AFTER `ALLOWED_HOME_WRITES` so Seatbelt's
        // last-match precedence prevents sandbox escape via hook or MCP injection.
        for rel in DENIED_HOME_CONFIG_DIRS {
            push_deny_rule(
                &mut lines,
                "file-write*",
                "subpath",
                &Path::new(&home_real).join(rel),
            );
        }
        for rel in DENIED_HOME_CONFIG_FILES {
            push_deny_rule(
                &mut lines,
                "file-write*",
                "literal",
                &Path::new(&home_real).join(rel),
            );
        }
        // Deny credential reads after all allow rules (both raw and canonical paths so symlinked
        // dotfiles like `~/.ssh -> ~/dotfiles/ssh` are also blocked).
        for rel in DENIED_HOME_READ_DIRS {
            push_deny_rule(
                &mut lines,
                "file-read*",
                "subpath",
                &Path::new(&home_real).join(rel),
            );
        }
        for rel in DENIED_HOME_READ_FILES {
            push_deny_rule(
                &mut lines,
                "file-read*",
                "literal",
                &Path::new(&home_real).join(rel),
            );
        }
    }

    lines.join("\n")
}

/// Emits a Seatbelt deny rule for `path` and, if `path` resolves through a symlink to a different
/// canonical path, emits a second rule for the canonical target as well.
#[cfg(any(target_os = "macos", test))]
fn push_deny_rule(lines: &mut Vec<String>, op: &str, matcher: &str, path: &Path) {
    let raw = path.to_string_lossy();
    lines.push(format!("(deny {op} ({matcher} \"{}\"))", sbpl_escape(&raw)));
    if let Ok(canon) = std::fs::canonicalize(path) {
        let canon_str = canon.to_string_lossy();
        if canon_str != raw {
            lines.push(format!(
                "(deny {op} ({matcher} \"{}\"))",
                sbpl_escape(&canon_str)
            ));
        }
    }
}

/// Resolves `(gitdir, Option<commondir>)` when `worktree/.git` is a linked worktree pointer file.
#[cfg(any(target_os = "macos", test))]
fn linked_worktree_git_dirs(worktree: &Path) -> Option<(PathBuf, Option<PathBuf>)> {
    let dot_git = worktree.join(".git");
    if !dot_git.is_file() {
        return None;
    }
    let contents = std::fs::read_to_string(&dot_git).ok()?;
    let rel = contents.trim().strip_prefix("gitdir:")?.trim();
    if rel.is_empty() {
        return None;
    }
    let gitdir = if Path::new(rel).is_absolute() {
        PathBuf::from(rel)
    } else {
        worktree.join(rel)
    };
    let commondir = std::fs::read_to_string(gitdir.join("commondir"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .map(|c| {
            let p = Path::new(&c);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                gitdir.join(p)
            }
        });
    Some((gitdir, commondir))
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
    fn seatbelt_profile_denies_credentials_and_agent_configs_and_restricts_writes() {
        let profile = build_profile(
            Path::new("/Users/dev/.postil/worktrees/pr-42"),
            Some(Path::new("/Users/dev")),
            Some(Path::new("/var/folders/ab/tmp")),
            false,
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
        assert!(profile.contains("(deny file-read* (literal \"/Users/dev/.netrc\"))"));
        assert!(profile.contains("(deny file-read* (literal \"/Users/dev/.docker/config.json\"))"));
        // Persistent agent configs must be denied AFTER ALLOWED_HOME_WRITES.
        let allow_claude = profile
            .find("(allow file-write* (subpath \"/Users/dev/.claude\"))")
            .unwrap();
        let deny_claude_settings = profile
            .find("(deny file-write* (literal \"/Users/dev/.claude/settings.json\"))")
            .unwrap();
        assert!(deny_claude_settings > allow_claude);
    }

    #[test]
    fn seatbelt_profile_allows_linked_worktree_gitdir_while_denying_hooks() {
        let dir = crate::testing::TempDir::new("sandbox-worktree");
        let common = dir.path().join("repo/.git");
        let wt_gitdir = common.join("worktrees/pr-1");
        let worktree = dir.path().join("wt");
        std::fs::create_dir_all(&wt_gitdir).unwrap();
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", wt_gitdir.display()),
        )
        .unwrap();
        std::fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();

        let profile = build_profile(&worktree, None, None, false);
        assert!(profile.contains("worktrees/pr-1"));
        assert!(profile.contains("/objects\""));
        assert!(profile.contains("(deny file-write* (subpath "));
        assert!(profile.contains("/hooks\""));
        assert!(profile.contains("/config\""));
    }

    #[test]
    fn seatbelt_read_only_profile_blocks_worktree_and_git_writes() {
        let dir = crate::testing::TempDir::new("sandbox-readonly");
        let repo = dir.path().join("live-repo");
        std::fs::create_dir_all(&repo).unwrap();

        let profile = build_profile(&repo, Some(Path::new("/Users/dev")), Some(dir.path()), true);
        let repo_real = canonical_or_raw(&repo);
        assert!(
            !profile.contains(&format!("(allow file-write* (subpath \"{repo_real}\"))")),
            "read-only profile must never allow writes to the repository: {profile}"
        );
        let allow_tmp = profile
            .find("(allow file-write* (subpath \"/tmp\"))")
            .unwrap();
        let deny_repo = profile
            .find(&format!("(deny file-write* (subpath \"{repo_real}\"))"))
            .unwrap();
        assert!(
            deny_repo > allow_tmp,
            "read-only worktree deny must come after temp dir allow rules"
        );
        assert!(profile.contains("(deny file-read* (subpath \"/Users/dev/.ssh\"))"));
    }

    #[test]
    fn sbpl_escape_handles_quotes_backslashes_and_newlines() {
        assert_eq!(sbpl_escape("a\"b\\c\nd"), "a\\\"b\\\\cd");
    }
}
