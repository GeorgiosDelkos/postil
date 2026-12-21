//! macOS Seatbelt (`sandbox-exec`) containment for untrusted agent checkouts.
//!
//! When Postil launches a coding agent in an untrusted checkout (such as a GitHub pull request
//! worktree), the agent binary itself runs outside ACP's permission callbacks during startup
//! and tool execution. Wrapping the child process in `sandbox-exec` adds an OS-level boundary
//! that blocks reading sensitive user credentials (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`,
//! `~/.config/gh`, `~/.config/git`, `~/.config/gcloud`, `~/.azure`, `~/.config/hippius-mem`,
//! `~/.netrc`, `~/.git-credentials`, `~/.npmrc`, `~/.pypirc`, `~/.cargo/credentials*`,
//! `~/.docker/config.json`, plus `~/.codex/auth.json` for non-Codex agents), denies writing
//! persistent agent hook, skill, instruction, MCP, or auth configuration files under `$HOME`
//! (including `~/.codex/auth.json` and the `~/.gemini/antigravity` directory literal), redirects
//! npm/XDG caches to a Postil-owned untrusted cache directory, blocks
//! LaunchServices/AppleEvents/launchd escapes, and restricts filesystem writes to the worktree
//! (excluding `.git` and git redirection/hook/config/replace metadata), temporary folders, and
//! agent runtime folders.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Path to macOS's built-in Seatbelt wrapper binary.
#[cfg(all(target_os = "macos", not(test)))]
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Sensitive directories under `$HOME` that an untrusted agent checkout must never read.
#[cfg(any(target_os = "macos", test))]
const DENIED_HOME_READ_DIRS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".config/gh",
    ".config/git",
    ".config/gcloud",
    ".azure",
    ".config/hippius-mem",
];

/// Sensitive single files under `$HOME` that an untrusted agent checkout must never read.
#[cfg(any(target_os = "macos", test))]
const DENIED_HOME_READ_FILES: &[&str] = &[
    ".netrc",
    ".git-credentials",
    ".npmrc",
    ".pypirc",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".docker/config.json",
];

/// Runtime session folders under `$HOME` that coding agents (Claude, Codex, Grok, Antigravity)
/// need to write ephemeral session state into, plus Postil's dedicated untrusted cache folder
/// (for redirected `NPM_CONFIG_CACHE` and `XDG_CACHE_HOME` so untrusted runs never poison
/// `~/.npm/_npx` or `~/.cache/pre-commit`).
#[cfg(any(target_os = "macos", test))]
const ALLOWED_HOME_WRITES: &[&str] = &[
    ".claude",
    ".codex",
    ".grok",
    ".gemini",
    ".postil/sandbox-cache",
];

/// Persistent agent configuration, instruction, and MCP files under `$HOME` whose writes are
/// denied AFTER [`ALLOWED_HOME_WRITES`] so a malicious PR agent cannot plant hooks, skills, or
/// MCP servers that would execute unsandboxed on the next trusted run.
///
/// Includes the top-level writable agent folders (`.claude`, `.codex`, `.grok`, `.gemini`) and
/// `.gemini/antigravity*` as `literal` denies so an agent cannot rename/swap a parent directory
/// with a symlink in `/tmp` to bypass nested denies, while keeping ephemeral session subfolders
/// writable inside them.
#[cfg(any(target_os = "macos", test))]
const DENIED_HOME_CONFIG_FILES: &[&str] = &[
    ".claude",
    ".claude.json",
    ".claude/settings.json",
    ".claude/settings.local.json",
    ".claude/CLAUDE.md",
    ".codex",
    ".codex/auth.json",
    ".codex/config.toml",
    ".codex/AGENTS.md",
    ".gemini",
    ".gemini/settings.json",
    ".gemini/GEMINI.md",
    ".gemini/antigravity",
    ".gemini/antigravity/mcp_config.json",
    ".gemini/antigravity-cli",
    ".gemini/antigravity-cli/mcp_config.json",
    ".gemini/antigravity-ide",
    ".gemini/antigravity-ide/mcp_config.json",
    ".grok",
    ".grok/settings.json",
    ".grok/user-settings.json",
    ".grok/config.toml",
    ".grok/trusted_folders.toml",
    ".grok/GROK.md",
];

/// Persistent agent hook, command, skill, and plugin directories under `$HOME` denied for
/// writes after [`ALLOWED_HOME_WRITES`].
#[cfg(any(target_os = "macos", test))]
const DENIED_HOME_CONFIG_DIRS: &[&str] = &[
    ".claude/hooks",
    ".claude/commands",
    ".claude/agents",
    ".claude/skills",
    ".claude/plugins",
    ".codex/skills",
    ".gemini/config",
    ".gemini/hooks",
    ".gemini/skills",
    ".grok/hooks",
    ".grok/rules",
    ".grok/skills",
];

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

/// True only when `POSTIL_NO_SANDBOX` is explicitly enabled (`1` or `true`, case-insensitive).
/// Values like `0`, `false`, or empty keep sandboxing active.
#[cfg(any(target_os = "macos", test))]
fn is_sandbox_disabled(val: Option<&OsStr>) -> bool {
    val.and_then(OsStr::to_str).is_some_and(|raw| {
        let trimmed = raw.trim();
        trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
    })
}

/// True when the command launches Codex (directly or via `@zed-industries/codex-acp`), so
/// Seatbelt can allow reading `~/.codex/auth.json` for Codex's own API auth while denying
/// writes for all agents and denying reads for every other agent.
#[cfg(any(target_os = "macos", test))]
fn is_codex_command(program: &Path, args: &[OsString]) -> bool {
    let prog_is_codex = program
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| {
            let lower = name.to_ascii_lowercase();
            lower == "codex" || lower == "codex-acp" || lower.starts_with("codex-")
        });
    if prog_is_codex {
        return true;
    }
    args.iter().filter_map(|arg| arg.to_str()).any(|arg| {
        let lower = arg.to_ascii_lowercase();
        lower == "codex" || lower.contains("codex-acp") || lower.ends_with("/codex")
    })
}

/// Builds a `Command` that executes `program` with `args`, wrapping it in macOS Seatbelt
/// (`sandbox-exec`) when `mode != SandboxMode::None` and sandboxing is not disabled
/// (`POSTIL_NO_SANDBOX=1` or `#[cfg(test)]`).
///
/// Fails closed if Seatbelt cannot be constructed (missing `/usr/bin/sandbox-exec`, unset `HOME`,
/// or a path containing control characters that cannot be represented in SBPL).
#[cfg_attr(
    not(all(target_os = "macos", not(test))),
    expect(
        clippy::unnecessary_wraps,
        reason = "macOS non-test builds return Err when Seatbelt cannot fail closed"
    )
)]
pub(crate) fn agent_command<I, S>(
    program: &Path,
    args: I,
    cwd: &Path,
    mode: SandboxMode,
) -> std::io::Result<Command>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    #[cfg(all(target_os = "macos", not(test)))]
    if mode != SandboxMode::None
        && !is_sandbox_disabled(std::env::var_os("POSTIL_NO_SANDBOX").as_deref())
    {
        if !Path::new(SANDBOX_EXEC).is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "macOS Seatbelt (/usr/bin/sandbox-exec) is unavailable; refusing to run \
                 untrusted agent unsandboxed",
            ));
        }

        let home = std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "HOME is unset; refusing to run untrusted agent without home credential denies",
                )
            })?;

        let tmpdir = std::env::var_os("TMPDIR")
            .filter(|t| !t.is_empty())
            .map(PathBuf::from);

        let collected_args: Vec<OsString> = args
            .into_iter()
            .map(|arg| arg.as_ref().to_os_string())
            .collect();
        let allow_codex_auth_read = is_codex_command(program, &collected_args);
        let profile = build_profile(
            cwd,
            Some(&home),
            tmpdir.as_deref(),
            mode == SandboxMode::ReadOnly,
            allow_codex_auth_read,
        )?;

        let mut command = Command::new(SANDBOX_EXEC);
        command.arg("-p").arg(profile).arg("--").arg(program);
        command.args(&collected_args);

        // Keep untrusted npm/XDG caches isolated from `~/.npm` and `~/.cache` while still
        // reusing cached `npx` agent packages across untrusted runs.
        let cache_root = home.join(".postil/sandbox-cache");
        let npm_cache = cache_root.join("npm");
        let xdg_cache = cache_root.join("xdg");

        drop(std::fs::create_dir_all(&npm_cache));
        drop(std::fs::create_dir_all(&xdg_cache));
        command
            .env("NPM_CONFIG_CACHE", &npm_cache)
            .env("XDG_CACHE_HOME", &xdg_cache);

        return Ok(command);
    }

    #[cfg(not(all(target_os = "macos", not(test))))]
    let _ = (cwd, mode);

    let mut command = Command::new(program);
    command.args(args);

    Ok(command)
}

/// Generates a macOS Seatbelt (SBPL) profile for running an agent in `worktree`.
///
/// Policy (Seatbelt applies last-match precedence, so ALL `(allow ...)` rules are emitted before
/// ALL `(deny ...)` rules):
/// - Default allow for reads, Mach IPC, dyld shared cache, and network (agents call LLM APIs),
/// - Deny all filesystem writes except temporary directories, `/dev`, agent runtime folders and
///   Postil's untrusted cache under `home`, and — unless `read_only_worktree` is true —
///   `worktree` and linked worktree git metadata,
/// - Explicitly deny writing `<worktree>/.git`, `<gitdir>/{hooks,config,config.worktree,
///   commondir,gitdir}`, and `<common>/{hooks,config,refs/replace}` (using canonical parent paths
///   so missing files are still covered even under `/var` or relative `commondir`),
/// - Explicitly deny writing persistent agent config/hook/instruction/MCP paths under `home`,
/// - Explicitly deny reading credential stores under `home` (both raw and canonicalized paths to
///   block symlink bypasses),
/// - Deny `lsopen`, `appleevent-send`, and launching `/bin/launchctl`, `/usr/bin/open`, and
///   `/usr/bin/osascript` to block out-of-sandbox execution via LaunchServices/launchd.
#[cfg(any(target_os = "macos", test))]
fn build_profile(
    worktree: &Path,
    home: Option<&Path>,
    tmpdir: Option<&Path>,
    read_only_worktree: bool,
    allow_codex_auth_read: bool,
) -> std::io::Result<String> {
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

    let worktree_real = canonical_or_raw(worktree);
    let linked_git = if read_only_worktree {
        None
    } else {
        linked_worktree_git_dirs(worktree)
    };

    // 1. Emit ALL allow rules before any deny rules (Seatbelt uses last-match precedence, so a
    //    `TMPDIR` or `HOME` allow emitted later would override earlier denies).
    if !read_only_worktree {
        push_worktree_allows(&mut lines, &worktree_real, linked_git.as_ref())?;
    }

    if let Some(tmp) = tmpdir {
        lines.push(format!(
            "(allow file-write* (subpath \"{}\"))",
            sbpl_escape(&canonical_or_raw(tmp))?
        ));
    }

    let home_real = home.map(canonical_or_raw);
    if let Some(home_real) = &home_real {
        for rel in ALLOWED_HOME_WRITES {
            let full = Path::new(home_real).join(rel);
            lines.push(format!(
                "(allow file-write* (subpath \"{}\"))",
                sbpl_escape(&full.to_string_lossy())?
            ));
        }
    }

    // 2. Emit ALL deny rules LAST so no earlier allow (including `/tmp`, `TMPDIR`, worktree, or
    //    `ALLOWED_HOME_WRITES`) can override them.
    if read_only_worktree {
        push_deny_rule(&mut lines, "file-write*", "subpath", worktree)?;
    } else {
        push_worktree_denies(&mut lines, worktree, &worktree_real, linked_git.as_ref())?;
    }

    if let Some(home_real) = &home_real {
        push_home_denies(&mut lines, home_real, allow_codex_auth_read)?;
    }

    // Block launching unsandboxed processes via LaunchServices, AppleEvents, or launchd.
    lines.push("(deny lsopen)".to_owned());
    lines.push("(deny appleevent-send)".to_owned());
    lines.push(
        "(deny process-exec (literal \"/bin/launchctl\") (literal \"/usr/bin/open\") \
         (literal \"/usr/bin/osascript\"))"
            .to_owned(),
    );

    Ok(lines.join("\n"))
}

#[cfg(any(target_os = "macos", test))]
fn push_worktree_allows(
    lines: &mut Vec<String>,
    worktree_real: &str,
    linked_git: Option<&(PathBuf, Option<PathBuf>)>,
) -> std::io::Result<()> {
    lines.push(format!(
        "(allow file-write* (subpath \"{}\"))",
        sbpl_escape(worktree_real)?
    ));

    let Some((gitdir, commondir)) = linked_git else {
        return Ok(());
    };

    let gitdir_real = canonical_or_raw(gitdir);
    lines.push(format!(
        "(allow file-write* (subpath \"{}\"))",
        sbpl_escape(&gitdir_real)?
    ));

    let Some(common) = commondir else {
        return Ok(());
    };

    let common_real = canonical_or_raw(common);
    for sub in ["objects", "refs", "logs"] {
        let target = Path::new(&common_real).join(sub);
        lines.push(format!(
            "(allow file-write* (subpath \"{}\"))",
            sbpl_escape(&target.to_string_lossy())?
        ));
    }

    for file in ["packed-refs", "packed-refs.lock"] {
        let target = Path::new(&common_real).join(file);
        lines.push(format!(
            "(allow file-write* (literal \"{}\"))",
            sbpl_escape(&target.to_string_lossy())?
        ));
    }

    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn push_worktree_denies(
    lines: &mut Vec<String>,
    worktree: &Path,
    worktree_real: &str,
    linked_git: Option<&(PathBuf, Option<PathBuf>)>,
) -> std::io::Result<()> {
    // Prevent rewriting `<worktree>/.git` to redirect git to an attacker config inside the
    // writable worktree.
    push_deny_rule(
        lines,
        "file-write*",
        "literal",
        &Path::new(worktree_real).join(".git"),
    )?;
    if worktree_real != worktree.to_string_lossy() {
        push_deny_rule(lines, "file-write*", "literal", &worktree.join(".git"))?;
    }

    let Some((gitdir, commondir)) = linked_git else {
        let dot_git = worktree.join(".git");
        if dot_git.is_dir() {
            let git_real = canonical_or_raw(&dot_git);
            let git_base = Path::new(&git_real);
            push_deny_rule(lines, "file-write*", "subpath", &git_base.join("hooks"))?;
            push_deny_rule(
                lines,
                "file-write*",
                "subpath",
                &git_base.join("refs/replace"),
            )?;
            for file in ["config", "config.worktree"] {
                push_deny_rule(lines, "file-write*", "literal", &git_base.join(file))?;
            }
        }

        return Ok(());
    };

    // Canonicalize parents BEFORE joining potentially non-existent children (`hooks`, `config`,
    // `config.worktree`, `refs/replace`) so deny rules match the canonical allow prefixes above
    // even under `/var` or relative `commondir`.
    let gitdir_real = canonical_or_raw(gitdir);
    let gitdir_base = Path::new(&gitdir_real);
    push_deny_rule(lines, "file-write*", "subpath", &gitdir_base.join("hooks"))?;
    for file in ["config", "config.worktree", "commondir", "gitdir"] {
        push_deny_rule(lines, "file-write*", "literal", &gitdir_base.join(file))?;
    }

    if let Some(common) = commondir {
        let common_real = canonical_or_raw(common);
        let common_base = Path::new(&common_real);
        push_deny_rule(lines, "file-write*", "subpath", &common_base.join("hooks"))?;
        push_deny_rule(lines, "file-write*", "literal", &common_base.join("config"))?;
        push_deny_rule(
            lines,
            "file-write*",
            "subpath",
            &common_base.join("refs/replace"),
        )?;
    }

    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn push_home_denies(
    lines: &mut Vec<String>,
    home_real: &str,
    allow_codex_auth_read: bool,
) -> std::io::Result<()> {
    for rel in DENIED_HOME_CONFIG_DIRS {
        let target = Path::new(home_real).join(rel);
        push_deny_rule(lines, "file-write*", "subpath", &target)?;
        push_ci_regex_deny(lines, "file-write*", &target, true)?;
    }

    for rel in DENIED_HOME_CONFIG_FILES {
        let target = Path::new(home_real).join(rel);
        push_deny_rule(lines, "file-write*", "literal", &target)?;
        push_ci_regex_deny(lines, "file-write*", &target, false)?;
    }

    // Deny credential reads (both raw and canonical paths so symlinked dotfiles like
    // `~/.ssh -> ~/dotfiles/ssh` are also blocked).
    for rel in DENIED_HOME_READ_DIRS {
        push_deny_rule(
            lines,
            "file-read*",
            "subpath",
            &Path::new(home_real).join(rel),
        )?;
    }

    for rel in DENIED_HOME_READ_FILES {
        push_deny_rule(
            lines,
            "file-read*",
            "literal",
            &Path::new(home_real).join(rel),
        )?;
    }

    if !allow_codex_auth_read {
        push_deny_rule(
            lines,
            "file-read*",
            "literal",
            &Path::new(home_real).join(".codex/auth.json"),
        )?;
    }

    Ok(())
}

/// Emits a Seatbelt deny rule for `path` and, if `path` resolves through a symlink to a different
/// canonical path, emits a second rule for the canonical target as well.
#[cfg(any(target_os = "macos", test))]
fn push_deny_rule(
    lines: &mut Vec<String>,
    op: &str,
    matcher: &str,
    path: &Path,
) -> std::io::Result<()> {
    let raw = path.to_string_lossy();
    lines.push(format!(
        "(deny {op} ({matcher} \"{}\"))",
        sbpl_escape(&raw)?
    ));
    if let Ok(canon) = std::fs::canonicalize(path) {
        let canon_str = canon.to_string_lossy();
        if canon_str != raw {
            lines.push(format!(
                "(deny {op} ({matcher} \"{}\"))",
                sbpl_escape(&canon_str)?
            ));
        }
    }

    Ok(())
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

/// Emits a case-insensitive SBPL `(regex #"^...$")` deny rule for `path` (and its canonical
/// target if symlinked) so creating non-existent config files or folders under alternate casing
/// (e.g., `~/.grok/grok.md` or `~/.grok/HOOKS`) cannot bypass case-sensitive `literal`/`subpath`
/// denies on case-insensitive macOS APFS.
#[cfg(any(target_os = "macos", test))]
fn push_ci_regex_deny(
    lines: &mut Vec<String>,
    op: &str,
    path: &Path,
    is_subpath: bool,
) -> std::io::Result<()> {
    let raw = path.to_string_lossy();
    lines.push(format!(
        "(deny {op} (regex #\"{}\"))",
        sbpl_ci_regex(&raw, is_subpath)?
    ));
    if let Ok(canon) = std::fs::canonicalize(path) {
        let canon_str = canon.to_string_lossy();
        if canon_str != raw {
            lines.push(format!(
                "(deny {op} (regex #\"{}\"))",
                sbpl_ci_regex(&canon_str, is_subpath)?
            ));
        }
    }

    Ok(())
}

/// Builds a case-insensitive POSIX ERE regex string for SBPL `#""` matching `raw` exactly (or
/// `raw` and its descendants when `is_subpath` is true).
#[cfg(any(target_os = "macos", test))]
fn sbpl_ci_regex(raw: &str, is_subpath: bool) -> std::io::Result<String> {
    let mut out = String::with_capacity(raw.len() * 2 + 8);
    out.push('^');
    for ch in raw.chars() {
        match ch {
            '\n' | '\r' | '\0' => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "sandbox path contains an unsupported control character",
                ));
            }
            'a'..='z' | 'A'..='Z' => {
                out.push('[');
                out.push(ch.to_ascii_lowercase());
                out.push(ch.to_ascii_uppercase());
                out.push(']');
            }
            '\\' => out.push_str("\\\\\\\\"),
            '"' => out.push_str("\\\""),
            '.' | '^' | '$' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }

    if is_subpath {
        out.push_str("(/|$)");
    } else {
        out.push('$');
    }

    Ok(out)
}
/// Escapes `\` and `"` for Seatbelt SBPL double-quoted string literals, rejecting control
/// characters (`\n`, `\r`, `\0`) that would otherwise silently mangle a deny rule target.
#[cfg(any(target_os = "macos", test))]
fn sbpl_escape(raw: &str) -> std::io::Result<String> {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' | '\0' => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "sandbox path contains an unsupported control character",
                ));
            }
            other => out.push(other),
        }
    }
    Ok(out)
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
            false,
        )
        .unwrap();
        assert!(profile.starts_with("(version 1)\n(allow default)\n"));
        assert!(profile.contains("(deny file-write* (subpath \"/\"))"));
        assert!(
            profile
                .contains("(allow file-write* (subpath \"/Users/dev/.postil/worktrees/pr-42\"))")
        );
        assert!(
            profile.contains(
                "(deny file-write* (literal \"/Users/dev/.postil/worktrees/pr-42/.git\"))"
            )
        );
        assert!(profile.contains("(deny file-read* (subpath \"/Users/dev/.ssh\"))"));
        assert!(profile.contains("(deny file-read* (subpath \"/Users/dev/.aws\"))"));
        assert!(profile.contains("(deny file-read* (subpath \"/Users/dev/.config/gh\"))"));
        assert!(profile.contains("(deny file-read* (subpath \"/Users/dev/.config/git\"))"));
        assert!(profile.contains("(deny file-read* (subpath \"/Users/dev/.config/hippius-mem\"))"));
        assert!(profile.contains("(deny file-read* (literal \"/Users/dev/.netrc\"))"));
        assert!(profile.contains("(deny file-read* (literal \"/Users/dev/.git-credentials\"))"));
        assert!(profile.contains("(deny file-read* (literal \"/Users/dev/.npmrc\"))"));
        assert!(
            profile.contains("(deny file-read* (literal \"/Users/dev/.cargo/credentials.toml\"))")
        );
        assert!(profile.contains("(deny file-read* (literal \"/Users/dev/.docker/config.json\"))"));
        assert!(profile.contains("(deny file-read* (literal \"/Users/dev/.codex/auth.json\"))"));
        assert!(profile.contains("(deny file-write* (literal \"/Users/dev/.codex/auth.json\"))"));
        assert!(
            profile.contains("(deny file-write* (literal \"/Users/dev/.gemini/antigravity\"))")
        );
        assert!(!profile.contains("(allow file-write* (subpath \"/Users/dev/.npm\"))"));
        assert!(!profile.contains("(allow file-write* (subpath \"/Users/dev/.cache\"))"));
        assert!(
            profile.contains("(allow file-write* (subpath \"/Users/dev/.postil/sandbox-cache\"))")
        );
        assert!(profile.contains("(deny lsopen)"));
        assert!(profile.contains("(deny appleevent-send)"));
        assert!(profile.contains("(literal \"/bin/launchctl\")"));

        // Persistent agent configs must be denied AFTER ALLOWED_HOME_WRITES.
        let allow_claude = profile
            .find("(allow file-write* (subpath \"/Users/dev/.claude\"))")
            .unwrap();

        let deny_claude_settings = profile
            .find("(deny file-write* (literal \"/Users/dev/.claude/settings.json\"))")
            .unwrap();

        let deny_claude_md = profile
            .find("(deny file-write* (literal \"/Users/dev/.claude/CLAUDE.md\"))")
            .unwrap();

        let deny_mcp = profile
            .find("(deny file-write* (literal \"/Users/dev/.gemini/antigravity/mcp_config.json\"))")
            .unwrap();

        assert!(deny_claude_settings > allow_claude);
        assert!(deny_claude_md > allow_claude);
        assert!(deny_mcp > allow_claude);

        // Codex itself is allowed to read `~/.codex/auth.json` but still denied writing it.
        let codex_profile = build_profile(
            Path::new("/Users/dev/.postil/worktrees/pr-42"),
            Some(Path::new("/Users/dev")),
            Some(Path::new("/var/folders/ab/tmp")),
            false,
            true,
        )
        .unwrap();
        assert!(
            !codex_profile.contains("(deny file-read* (literal \"/Users/dev/.codex/auth.json\"))")
        );
        assert!(
            codex_profile.contains("(deny file-write* (literal \"/Users/dev/.codex/auth.json\"))")
        );
    }

    #[test]
    fn seatbelt_profile_denies_top_level_agent_dirs_agy_grok_and_case_variants() {
        let profile = build_profile(
            Path::new("/Users/dev/.postil/worktrees/pr-42"),
            Some(Path::new("/Users/dev")),
            Some(Path::new("/var/folders/ab/tmp")),
            false,
            false,
        )
        .unwrap();
        let allow_gemini = profile
            .find("(allow file-write* (subpath \"/Users/dev/.gemini\"))")
            .unwrap();

        let allow_grok = profile
            .find("(allow file-write* (subpath \"/Users/dev/.grok\"))")
            .unwrap();
        for expected in [
            "(deny file-write* (literal \"/Users/dev/.claude\"))",
            "(deny file-write* (literal \"/Users/dev/.codex\"))",
            "(deny file-write* (literal \"/Users/dev/.gemini\"))",
            "(deny file-write* (literal \"/Users/dev/.grok\"))",
            "(deny file-write* (literal \"/Users/dev/.gemini/antigravity-cli\"))",
            "(deny file-write* (literal \"/Users/dev/.gemini/antigravity-cli/mcp_config.json\"))",
            "(deny file-write* (literal \"/Users/dev/.gemini/antigravity-ide\"))",
            "(deny file-write* (literal \"/Users/dev/.gemini/antigravity-ide/mcp_config.json\"))",
            "(deny file-write* (subpath \"/Users/dev/.gemini/config\"))",
            "(deny file-write* (subpath \"/Users/dev/.gemini/hooks\"))",
            "(deny file-write* (literal \"/Users/dev/.grok/config.toml\"))",
            "(deny file-write* (literal \"/Users/dev/.grok/trusted_folders.toml\"))",
            "(deny file-write* (literal \"/Users/dev/.grok/GROK.md\"))",
            "(deny file-write* (subpath \"/Users/dev/.grok/hooks\"))",
            "(deny file-write* (subpath \"/Users/dev/.grok/rules\"))",
            "(deny file-write* (subpath \"/Users/dev/.grok/skills\"))",
            "(deny file-write* (regex #\"^/[uU][sS][eE][rR][sS]/[dD][eE][vV]/\\.[gG][rR][oO][kK]/[gG][rR][oO][kK]\\.[mM][dD]$\"))",
            "(deny file-write* (regex #\"^/[uU][sS][eE][rR][sS]/[dD][eE][vV]/\\.[gG][rR][oO][kK]/[hH][oO][oO][kK][sS](/|$)\"))",
        ] {
            let pos = profile
                .find(expected)
                .unwrap_or_else(|| panic!("missing {expected} in:\n{profile}"));
            assert!(pos > allow_gemini && pos > allow_grok, "{expected}");
        }
    }

    #[test]
    fn seatbelt_profile_denies_hooks_and_config_in_non_linked_git_directory() {
        let dir = crate::testing::TempDir::new("sandbox-regular-git");
        let repo = dir.path().join("repo");
        let dot_git = repo.join(".git");
        std::fs::create_dir_all(&dot_git).unwrap();

        let profile = build_profile(&repo, None, Some(dir.path()), false, false).unwrap();
        let git_real = canonical_or_raw(&dot_git);
        let allow_tmp = profile
            .find(&format!(
                "(allow file-write* (subpath \"{}\"))",
                canonical_or_raw(dir.path())
            ))
            .unwrap();
        for expected in [
            format!("(deny file-write* (subpath \"{git_real}/hooks\"))"),
            format!("(deny file-write* (subpath \"{git_real}/refs/replace\"))"),
            format!("(deny file-write* (literal \"{git_real}/config\"))"),
            format!("(deny file-write* (literal \"{git_real}/config.worktree\"))"),
        ] {
            let pos = profile
                .find(&expected)
                .unwrap_or_else(|| panic!("missing deny rule {expected} in:\n{profile}"));
            assert!(pos > allow_tmp);
        }
    }

    #[test]
    fn is_codex_command_detects_direct_and_npx_codex_invocations() {
        assert!(is_codex_command(Path::new("/opt/homebrew/bin/codex"), &[]));
        assert!(is_codex_command(
            Path::new("/usr/local/bin/npx"),
            &[
                OsString::from("-y"),
                OsString::from("@zed-industries/codex-acp")
            ]
        ));
        assert!(!is_codex_command(
            Path::new("/opt/homebrew/bin/claude"),
            &[]
        ));
        assert!(!is_codex_command(Path::new("/opt/homebrew/bin/agy"), &[]));
    }

    #[test]
    fn seatbelt_profile_allows_linked_worktree_gitdir_while_denying_redirection_and_hooks() {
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

        // Pass `dir.path()` as TMPDIR to verify all denies land AFTER TMPDIR's allow rule.
        let profile = build_profile(&worktree, None, Some(dir.path()), false, false).unwrap();
        let wt_real = canonical_or_raw(&worktree);
        let gitdir_real = canonical_or_raw(&wt_gitdir);
        let common_real = canonical_or_raw(&common);
        let tmp_real = canonical_or_raw(dir.path());

        let allow_tmp = profile
            .find(&format!("(allow file-write* (subpath \"{tmp_real}\"))"))
            .unwrap();
        for expected_deny in [
            format!("(deny file-write* (literal \"{wt_real}/.git\"))"),
            format!("(deny file-write* (subpath \"{gitdir_real}/hooks\"))"),
            format!("(deny file-write* (literal \"{gitdir_real}/config\"))"),
            format!("(deny file-write* (literal \"{gitdir_real}/config.worktree\"))"),
            format!("(deny file-write* (literal \"{gitdir_real}/commondir\"))"),
            format!("(deny file-write* (literal \"{gitdir_real}/gitdir\"))"),
            format!("(deny file-write* (subpath \"{common_real}/hooks\"))"),
            format!("(deny file-write* (literal \"{common_real}/config\"))"),
            format!("(deny file-write* (subpath \"{common_real}/refs/replace\"))"),
        ] {
            let pos = profile
                .find(&expected_deny)
                .unwrap_or_else(|| panic!("missing deny rule {expected_deny} in:\n{profile}"));
            assert!(
                pos > allow_tmp,
                "deny rule {expected_deny} must appear after TMPDIR allow"
            );
        }
    }

    #[test]
    fn seatbelt_read_only_profile_blocks_worktree_and_git_writes() {
        let dir = crate::testing::TempDir::new("sandbox-readonly");
        let repo = dir.path().join("live-repo");
        std::fs::create_dir_all(&repo).unwrap();

        let profile = build_profile(
            &repo,
            Some(Path::new("/Users/dev")),
            Some(dir.path()),
            true,
            false,
        )
        .unwrap();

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
    fn postil_no_sandbox_only_disables_on_explicit_true_or_one() {
        assert!(!is_sandbox_disabled(None));
        assert!(!is_sandbox_disabled(Some(OsStr::new(""))));
        assert!(!is_sandbox_disabled(Some(OsStr::new("0"))));
        assert!(!is_sandbox_disabled(Some(OsStr::new("false"))));
        assert!(is_sandbox_disabled(Some(OsStr::new("1"))));
        assert!(is_sandbox_disabled(Some(OsStr::new("true"))));
        assert!(is_sandbox_disabled(Some(OsStr::new("TRUE"))));
    }

    #[test]
    fn sbpl_escape_escapes_quotes_and_backslashes_and_rejects_control_chars() {
        assert_eq!(sbpl_escape("a\"b\\cd").unwrap(), "a\\\"b\\\\cd");
        assert!(sbpl_escape("a\nb").is_err());
        assert!(sbpl_escape("a\rb").is_err());
        assert!(sbpl_escape("a\0b").is_err());
    }
}
