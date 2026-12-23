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
//! LaunchServices/AppleEvents/launchd escapes, keeps the SSH agent out of reach and, for every
//! agent but Claude, the Keychain, and restricts filesystem writes to the worktree (excluding
//! `.git` and git redirection/hook/config metadata), the branch it has checked out, temporary
//! folders, and the folders and files each agent keeps its sessions in.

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

/// Folders under `$HOME` that hold SSH agent sockets: OpenSSH's own, `gpg-agent`'s, 1Password's.
#[cfg(any(target_os = "macos", test))]
const DENIED_HOME_SOCKET_DIRS: &[&str] = &[
    ".ssh",
    ".gnupg",
    "Library/Group Containers/2BUA8C4S2C.com.1password",
];

/// The folders under `$HOME` that the coding agents (Claude, Codex, Grok, Antigravity) write their
/// sessions and logs into, plus Postil's dedicated untrusted cache folder (for redirected
/// `NPM_CONFIG_CACHE` and `XDG_CACHE_HOME` so untrusted runs never poison `~/.npm/_npx` or
/// `~/.cache/pre-commit`). Claude's is its project's own ([`claude_project_dir`]).
///
/// Named one by one, never an agent's whole folder: beside its sessions an agent keeps programs,
/// plugins, hooks, rules, memory and shell snapshots there, which a later trusted run loads or
/// executes. An agent does without what it cannot write: each was seen to finish a turn with
/// these alone.
#[cfg(any(target_os = "macos", test))]
const ALLOWED_HOME_WRITE_DIRS: &[&str] = &[
    ".codex/sessions",
    ".codex/log",
    ".grok/sessions",
    ".grok/logs",
    ".grok/memtrace",
    ".gemini/antigravity-cli/annotations",
    ".gemini/antigravity-cli/brain",
    ".gemini/antigravity-cli/conversations",
    ".gemini/antigravity-cli/crashes",
    ".gemini/antigravity-cli/implicit",
    ".gemini/antigravity-cli/log",
    ".postil/sandbox-cache",
];

/// The starts of the names of the state files under `$HOME` that the agents write: a database
/// with its version number and its `-wal` and `-shm` files, the id Codex opens to write at every
/// start, and Grok's sign-in with its lock and
/// the temporary file it is replaced from. Grok must save a sign-in it renewed, since the renewal
/// may end the old one everywhere.
#[cfg(any(target_os = "macos", test))]
const ALLOWED_HOME_WRITE_PREFIXES: &[&str] = &[
    ".codex/goals_",
    ".codex/installation_id",
    ".codex/logs_",
    ".codex/state_",
    ".gemini/antigravity-cli/conversation_summaries.db",
    ".grok/auth.json",
];

/// The longest name Claude gives a project's folder in full, in characters; it cuts a longer one
/// and adds a hash.
#[cfg(any(target_os = "macos", test))]
const CLAUDE_PROJECT_NAME_LIMIT: usize = 200;

/// Persistent agent configuration, instruction, and MCP files under `$HOME` whose writes are
/// denied AFTER [`ALLOWED_HOME_WRITE_DIRS`] so a malicious PR agent cannot plant hooks, skills, or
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
/// writes after [`ALLOWED_HOME_WRITE_DIRS`]. None is inside an allowed folder: they are a second
/// layer, should one be allowed too widely again.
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

/// The engineer's own places that a profile opens in part, or closes.
#[derive(Debug, Clone, Copy, Default)]
#[cfg(any(target_os = "macos", test))]
struct Host<'a> {
    home: Option<&'a Path>,
    tmpdir: Option<&'a Path>,
    /// What `SSH_AUTH_SOCK` names.
    ssh_socket: Option<&'a Path>,
}

/// Where an agent reads its sign-in from, which decides what [`build_profile`] keeps from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(target_os = "macos", test))]
enum SignIn {
    /// Claude's: the Keychain, through `/usr/bin/security`.
    Keychain,
    /// Codex's: `~/.codex/auth.json`.
    CodexFile,
    /// A file of its own, as Grok's and Antigravity's, or not known.
    Other,
}

#[cfg(any(target_os = "macos", test))]
impl SignIn {
    fn of(program: &Path, args: &[OsString]) -> Self {
        if is_codex_command(program, args) {
            Self::CodexFile
        } else if is_claude_command(program, args) {
            Self::Keychain
        } else {
            Self::Other
        }
    }
}

/// True when the command launches Claude, directly or through an adapter such as
/// `@agentclientprotocol/claude-agent-acp`: when the last part of a word of it names Claude.
#[cfg(any(target_os = "macos", test))]
fn is_claude_command(program: &Path, args: &[OsString]) -> bool {
    std::iter::once(program)
        .chain(args.iter().map(Path::new))
        .filter_map(|word| word.file_name()?.to_str())
        .any(|name| name.to_ascii_lowercase().contains("claude"))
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
        let ssh_socket = std::env::var_os("SSH_AUTH_SOCK")
            .filter(|socket| !socket.is_empty())
            .map(PathBuf::from);

        make_session_folders(&home, cwd);
        if mode == SandboxMode::UntrustedWorktree {
            make_branch_folders(cwd);
        }

        let profile = build_profile(
            cwd,
            Host {
                home: Some(&home),
                tmpdir: tmpdir.as_deref(),
                ssh_socket: ssh_socket.as_deref(),
            },
            mode == SandboxMode::ReadOnly,
            SignIn::of(program, &collected_args),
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
/// - Deny all filesystem writes except temporary directories, `/dev`, the agents' session folders
///   and Postil's untrusted cache under `home`, and — unless `read_only_worktree` is true —
///   `worktree`, linked worktree git metadata, the shared objects and the worktree's own branch,
/// - Deny moving an allowed folder itself, which would open what is denied inside it,
/// - Explicitly deny writing `<worktree>/.git`, `<gitdir>/{hooks,config,config.worktree,
///   commondir,gitdir}`, and `<common>/{hooks,config,refs/replace}` (using canonical parent paths
///   so missing files are still covered even under `/var` or relative `commondir`),
/// - Explicitly deny writing persistent agent config/hook/instruction/MCP paths under `host.home`,
/// - Explicitly deny reading credential stores under `home` (both raw and canonicalized paths to
///   block symlink bypasses),
/// - Deny connecting to the SSH agent, at `host.ssh_socket` and where such agents usually listen,
/// - Deny the Keychain, unless `sign_in` is there,
/// - Deny `lsopen`, `appleevent-send`, and launching `/bin/launchctl`, `/usr/bin/open`, and
///   `/usr/bin/osascript` to block out-of-sandbox execution via LaunchServices/launchd.
#[cfg(any(target_os = "macos", test))]
fn build_profile(
    worktree: &Path,
    host: Host<'_>,
    read_only_worktree: bool,
    sign_in: SignIn,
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

    if let Some(tmp) = host.tmpdir {
        push_allow_write(&mut lines, "subpath", canonical_or_raw(tmp))?;
    }

    let home_real = host.home.map(canonical_or_raw);
    if let Some(home_real) = &home_real {
        for folder in session_folders(Path::new(home_real), worktree) {
            push_allow_write(&mut lines, "subpath", folder)?;
        }

        for start in ALLOWED_HOME_WRITE_PREFIXES {
            push_allow_write(&mut lines, "prefix", Path::new(home_real).join(start))?;
        }
    }

    // 2. Emit ALL deny rules LAST so no earlier allow (including `/tmp`, `TMPDIR`, worktree, or
    //    `ALLOWED_HOME_WRITE_DIRS`) can override them.
    if read_only_worktree {
        push_deny_rule(&mut lines, "file-write*", "subpath", worktree)?;
    } else {
        push_worktree_denies(&mut lines, worktree, &worktree_real, linked_git.as_ref())?;
    }

    if let Some(home_real) = &home_real {
        for folder in session_folders(Path::new(home_real), worktree) {
            push_deny_rule(&mut lines, "file-write*", "literal", &folder)?;
        }

        // Claude reads a project's memory at the start of every later session there. Any case, as
        // on the disk, and no full path: Seatbelt refuses a string over 1020 bytes, which a
        // project's folder reaches when each letter is written in both cases.
        lines.push(
            "(deny file-write* (regex #\"/\\.claude/projects/[^/]+/[mM][eE][mM][oO][rR][yY](/|$)\"))"
                .to_owned(),
        );

        push_home_denies(&mut lines, home_real, sign_in)?;
    }

    push_ssh_agent_denies(&mut lines, home_real.as_deref(), host.ssh_socket)?;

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

/// Keeps the SSH agent, which signs in with the engineer's keys, from the sandbox.
#[cfg(any(target_os = "macos", test))]
fn push_ssh_agent_denies(
    lines: &mut Vec<String>,
    home_real: Option<&str>,
    ssh_socket: Option<&Path>,
) -> std::io::Result<()> {
    if let Some(socket) = ssh_socket {
        push_deny_rule(lines, "network-outbound", "literal", socket)?;
        push_deny_rule(lines, "file-write*", "literal", socket)?;
    }

    // macOS starts an agent of its own at login, whatever `SSH_AUTH_SOCK` names now. Its socket
    // is in `/var/run`, and was in `/tmp` on older versions.
    for op in ["network-outbound", "file-write*"] {
        lines.push(format!(
            "(deny {op} (regex #\"^(/private)?(/tmp|/var/run)/com\\.apple\\.launchd\\.[^/]+(/|$)\"))"
        ));
    }

    if let Some(home) = home_real {
        for rel in DENIED_HOME_SOCKET_DIRS {
            push_deny_rule(
                lines,
                "network-outbound",
                "subpath",
                &Path::new(home).join(rel),
            )?;
        }
    }

    Ok(())
}

/// The folders under `home` that an agent working in `worktree` may write.
#[cfg(any(target_os = "macos", test))]
fn session_folders(home: &Path, worktree: &Path) -> Vec<PathBuf> {
    ALLOWED_HOME_WRITE_DIRS
        .iter()
        .map(|rel| home.join(rel))
        .chain(claude_project_dir(home, worktree))
        .collect()
}

/// The folder Claude keeps the sessions of `worktree` in, `~/.claude/projects/<name>`: the path
/// with `-` for every character but ASCII letters and digits. `None` for a path too long for
/// Claude to use in full: its sessions there are not kept, so a follow-up starts a new one.
#[cfg(any(target_os = "macos", test))]
fn claude_project_dir(home: &Path, worktree: &Path) -> Option<PathBuf> {
    // Claude replaces UTF-16 units, so a character outside the first plane gives two.
    let name: String = canonical_or_raw(worktree)
        .encode_utf16()
        .map(|unit| match u8::try_from(unit) {
            Ok(byte) if byte.is_ascii_alphanumeric() => char::from(byte),
            _ => '-',
        })
        .collect();

    (name.len() <= CLAUDE_PROJECT_NAME_LIMIT).then(|| home.join(".claude/projects").join(name))
}

/// Makes the session folders that are missing, for the agents that have a folder under `home`:
/// the profile denies writing the folders themselves, so the agent cannot. A failure is left to
/// the agent, which then does without.
#[cfg(target_os = "macos")]
fn make_session_folders(home: &Path, worktree: &Path) {
    use std::os::unix::fs::DirBuilderExt as _;

    for folder in session_folders(home, worktree) {
        let has_agent = folder
            .strip_prefix(home)
            .ok()
            .and_then(|rel| rel.iter().next())
            .is_some_and(|agent| home.join(agent).is_dir());
        if has_agent {
            drop(
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(folder),
            );
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn push_worktree_allows(
    lines: &mut Vec<String>,
    worktree_real: &str,
    linked_git: Option<&(PathBuf, Option<PathBuf>)>,
) -> std::io::Result<()> {
    push_allow_write(lines, "subpath", worktree_real)?;

    let Some((gitdir, commondir)) = linked_git else {
        return Ok(());
    };
    push_allow_write(lines, "subpath", canonical_or_raw(gitdir))?;

    let Some(common) = commondir else {
        return Ok(());
    };
    let common_real = PathBuf::from(canonical_or_raw(common));
    push_allow_write(lines, "subpath", common_real.join("objects"))?;

    // Of the refs all worktrees share, a commit here moves only the branch checked out here.
    if let Some(branch) = thread_branch(gitdir) {
        for file in [
            branch.clone(),
            format!("{branch}.lock"),
            format!("logs/{branch}"),
        ] {
            push_allow_write(lines, "literal", common_real.join(file))?;
        }
    }

    Ok(())
}

/// The full name of the branch checked out in the worktree of `gitdir`, when it is one Postil
/// made for a thread (`refs/heads/postil/r3-fix`). Any other is not the agent's to move: Postil
/// puts the worktree back on the thread's branch before a run, so `HEAD` names another only when
/// something went wrong.
#[cfg(any(target_os = "macos", test))]
fn thread_branch(gitdir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(gitdir.join("HEAD")).ok()?;
    let branch = head.trim().strip_prefix("ref:")?.trim();
    let name = branch.strip_prefix("refs/heads/postil/")?;
    let is_plain = name.split('/').all(|part| !matches!(part, "" | "." | ".."));

    is_plain.then(|| branch.to_owned())
}

/// Makes the folders git keeps the thread's branch and its log in, when they are missing: git
/// removes them once their refs are packed, and the profile does not let the agent's git make
/// them again. A failure is left to git, which then names the folder.
#[cfg(target_os = "macos")]
fn make_branch_folders(worktree: &Path) {
    let Some((gitdir, Some(common))) = linked_worktree_git_dirs(worktree) else {
        return;
    };
    let Some(branch) = thread_branch(&gitdir) else {
        return;
    };

    for file in [common.join(&branch), common.join("logs").join(&branch)] {
        if let Some(folder) = file.parent() {
            drop(std::fs::create_dir_all(folder));
        }
    }
}

#[cfg(any(target_os = "macos", test))]
fn push_worktree_denies(
    lines: &mut Vec<String>,
    worktree: &Path,
    worktree_real: &str,
    linked_git: Option<&(PathBuf, Option<PathBuf>)>,
) -> std::io::Result<()> {
    // Moving the worktree away would open the `.git` in it, at its new place.
    push_deny_rule(lines, "file-write*", "literal", Path::new(worktree_real))?;

    // Prevent rewriting `<worktree>/.git` to redirect git to an attacker config inside the
    // writable worktree.
    let dot_git = worktree.join(".git");
    push_deny_rule(
        lines,
        "file-write*",
        "literal",
        &Path::new(worktree_real).join(".git"),
    )?;
    if worktree_real != worktree.to_string_lossy() {
        push_deny_rule(lines, "file-write*", "literal", &dot_git)?;
    }

    let Some((gitdir, commondir)) = linked_git else {
        if dot_git.is_dir() {
            push_git_denies(
                lines,
                &dot_git,
                &["hooks", "refs/replace"],
                &["config", "config.worktree"],
            )?;
        }

        return Ok(());
    };

    let gitdir_real = canonical_or_raw(gitdir);
    push_deny_rule(lines, "file-write*", "literal", Path::new(&gitdir_real))?;
    push_git_denies(
        lines,
        gitdir,
        &["hooks"],
        &["config", "config.worktree", "commondir", "gitdir"],
    )?;
    if let Some(common) = commondir {
        push_git_denies(lines, common, &["hooks", "refs/replace"], &["config"])?;
    }

    Ok(())
}

/// Denies writing the folders `dirs` and the files `files` of the git directory `git_dir`. It is
/// canonicalized BEFORE joining them, as they may not exist, so the rules match the canonical
/// allow prefixes even under `/var` or a relative `commondir`.
#[cfg(any(target_os = "macos", test))]
fn push_git_denies(
    lines: &mut Vec<String>,
    git_dir: &Path,
    dirs: &[&str],
    files: &[&str],
) -> std::io::Result<()> {
    let base = PathBuf::from(canonical_or_raw(git_dir));
    for dir in dirs {
        push_deny_rule(lines, "file-write*", "subpath", &base.join(dir))?;
    }

    for file in files {
        push_deny_rule(lines, "file-write*", "literal", &base.join(file))?;
    }

    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn push_home_denies(
    lines: &mut Vec<String>,
    home_real: &str,
    sign_in: SignIn,
) -> std::io::Result<()> {
    let home = Path::new(home_real);
    for rel in DENIED_HOME_CONFIG_DIRS {
        let target = home.join(rel);
        push_deny_rule(lines, "file-write*", "subpath", &target)?;
        push_ci_regex_deny(lines, "file-write*", &target, true)?;
    }

    for rel in DENIED_HOME_CONFIG_FILES {
        let target = home.join(rel);
        push_deny_rule(lines, "file-write*", "literal", &target)?;
        push_ci_regex_deny(lines, "file-write*", &target, false)?;
    }

    // Deny credential reads (both raw and canonical paths so symlinked dotfiles like
    // `~/.ssh -> ~/dotfiles/ssh` are also blocked).
    for rel in DENIED_HOME_READ_DIRS {
        push_deny_rule(lines, "file-read*", "subpath", &home.join(rel))?;
    }

    for rel in DENIED_HOME_READ_FILES {
        push_deny_rule(lines, "file-read*", "literal", &home.join(rel))?;
    }

    // Without its files the Keychain holds nothing for `/usr/bin/security` or any other program.
    // Its service stays reachable, since Codex loads the certificates it trusts through it.
    if sign_in != SignIn::Keychain {
        push_deny_rule(
            lines,
            "file-read*",
            "subpath",
            &home.join("Library/Keychains"),
        )?;
    }

    if sign_in != SignIn::CodexFile {
        push_deny_rule(
            lines,
            "file-read*",
            "literal",
            &home.join(".codex/auth.json"),
        )?;
    }

    Ok(())
}

/// Emits a Seatbelt rule that allows writing `path`, matched as it is given: the caller
/// canonicalizes it, or the folder it is in.
#[cfg(any(target_os = "macos", test))]
fn push_allow_write(
    lines: &mut Vec<String>,
    matcher: &str,
    path: impl AsRef<Path>,
) -> std::io::Result<()> {
    lines.push(format!(
        "(allow file-write* ({matcher} \"{}\"))",
        sbpl_escape(&path.as_ref().to_string_lossy())?
    ));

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
    for spelled in raw_and_canonical(path) {
        lines.push(format!(
            "(deny {op} ({matcher} \"{}\"))",
            sbpl_escape(&spelled)?
        ));
    }

    Ok(())
}

/// `path` as given, and its canonical form when that is another.
#[cfg(any(target_os = "macos", test))]
fn raw_and_canonical(path: &Path) -> Vec<String> {
    let raw = path.to_string_lossy().into_owned();
    let canonical = std::fs::canonicalize(path)
        .ok()
        .map(|canonical| canonical.to_string_lossy().into_owned())
        .filter(|canonical| *canonical != raw);

    std::iter::once(raw).chain(canonical).collect()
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

    // Joining an absolute path gives that path.
    let gitdir = worktree.join(rel);
    let commondir = std::fs::read_to_string(gitdir.join("commondir"))
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|common| !common.is_empty())
        .map(|common| gitdir.join(common));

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
    for spelled in raw_and_canonical(path) {
        lines.push(format!(
            "(deny {op} (regex #\"{}\"))",
            sbpl_ci_regex(&spelled, is_subpath)?
        ));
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
            '\n' | '\r' | '\0' => return Err(control_character()),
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

/// The refusal of a path no SBPL string or regex can hold.
#[cfg(any(target_os = "macos", test))]
fn control_character() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        "sandbox path contains an unsupported control character",
    )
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
            '\n' | '\r' | '\0' => return Err(control_character()),
            other => out.push(other),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host<'a>(home: Option<&'a str>, tmpdir: &'a Path) -> Host<'a> {
        Host {
            home: home.map(Path::new),
            tmpdir: Some(tmpdir),
            ssh_socket: None,
        }
    }

    #[test]
    fn seatbelt_profile_denies_credentials_and_agent_configs_and_restricts_writes() {
        let profile = build_profile(
            Path::new("/Users/dev/.postil/worktrees/pr-42"),
            host(Some("/Users/dev"), Path::new("/var/folders/ab/tmp")),
            false,
            SignIn::Other,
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
            .find("(allow file-write* (subpath \"/Users/dev/.claude/projects/-Users-dev--postil-worktrees-pr-42\"))")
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
            host(Some("/Users/dev"), Path::new("/var/folders/ab/tmp")),
            false,
            SignIn::CodexFile,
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
            host(Some("/Users/dev"), Path::new("/var/folders/ab/tmp")),
            false,
            SignIn::Other,
        )
        .unwrap();
        let allow_gemini = profile
            .find("(allow file-write* (prefix \"/Users/dev/.gemini/antigravity-cli/conversation_summaries.db\"))")
            .unwrap();

        let allow_grok = profile
            .find("(allow file-write* (prefix \"/Users/dev/.grok/auth.json\"))")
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

        let profile = build_profile(&repo, host(None, dir.path()), false, SignIn::Other).unwrap();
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
        let profile =
            build_profile(&worktree, host(None, dir.path()), false, SignIn::Other).unwrap();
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
            host(Some("/Users/dev"), dir.path()),
            true,
            SignIn::Other,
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

    #[test]
    fn the_sign_in_follows_the_agent_the_command_names() {
        let of = |program: &str, args: &[&str]| {
            let args: Vec<OsString> = args.iter().map(OsString::from).collect();
            SignIn::of(Path::new(program), &args)
        };

        let claude = ["-y", "@agentclientprotocol/claude-agent-acp"];
        assert_eq!(of("/usr/local/bin/npx", &claude), SignIn::Keychain);
        assert_eq!(of("/opt/homebrew/bin/claude", &[]), SignIn::Keychain);
        assert_eq!(
            of("/usr/local/bin/npx", &["-y", "@zed-industries/codex-acp"]),
            SignIn::CodexFile
        );
        assert_eq!(
            of("/Users/claude/.grok/bin/grok", &["agent", "stdio"]),
            SignIn::Other
        );
        assert_eq!(of("/Users/dev/.local/bin/agy", &["acp"]), SignIn::Other);
    }

    #[test]
    fn claudes_project_folder_is_named_after_the_whole_path() {
        let home = Path::new("/Users/dev");
        assert_eq!(
            claude_project_dir(home, Path::new("/Users/dev/.postil/w_1/é😀")),
            Some(home.join(".claude/projects/-Users-dev--postil-w-1----"))
        );

        let long = format!("/{}", "a".repeat(CLAUDE_PROJECT_NAME_LIMIT));
        assert_eq!(claude_project_dir(home, Path::new(&long)), None);
    }

    #[test]
    fn only_a_threads_own_branch_is_opened() {
        let dir = crate::testing::TempDir::new("sandbox-branch");
        let branch_of = |head: &str| {
            std::fs::write(dir.path().join("HEAD"), head).unwrap();
            thread_branch(dir.path())
        };

        assert_eq!(
            branch_of("ref: refs/heads/postil/r3-fix\n").as_deref(),
            Some("refs/heads/postil/r3-fix")
        );
        for other in [
            "ref: refs/heads/main\n",
            "ref: refs/heads/postil/../main\n",
            "ref: refs/heads/postil/\n",
            "0123456789012345678901234567890123456789\n",
        ] {
            assert_eq!(branch_of(other), None, "{other}");
        }
    }

    /// A home folder, a repository with a thread's worktree, and an agent's socket, made to run
    /// commands over under the real `sandbox-exec`.
    #[cfg(target_os = "macos")]
    struct RealSandbox {
        root: PathBuf,
        home: PathBuf,
        worktree: PathBuf,
        socket: PathBuf,
        _listener: std::os::unix::net::UnixListener,
    }

    #[cfg(target_os = "macos")]
    impl RealSandbox {
        /// `None` inside another sandbox, as macOS nests none.
        fn new(name: &str) -> Option<Self> {
            let works = Command::new("/usr/bin/sandbox-exec")
                .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
                .output()
                .unwrap()
                .status
                .success();
            if !works {
                assert!(std::env::var_os("CI").is_none(), "sandbox-exec must work");
                eprintln!("skipped: sandbox-exec does not work here, as inside another sandbox");

                return None;
            }

            // Beside the test's program, not in the temporary folder, which every profile opens.
            // A socket's path holds 104 bytes at most, too few there.
            let id = format!("{name}-{}", std::process::id());
            let root = std::env::current_exe()
                .unwrap()
                .with_file_name(format!("sandbox-{id}"));
            let socket = PathBuf::from(format!("/private/tmp/postil-{id}.sock"));
            let home = root.join("home");
            for folder in [
                ".claude/projects/other",
                ".codex/plugins",
                ".gemini/antigravity-cli/bin",
                ".grok/bin",
                "Library/Keychains",
                "repo",
            ] {
                std::fs::create_dir_all(home.join(folder)).unwrap();
            }
            std::fs::write(home.join("Library/Keychains/login.keychain-db"), "x").unwrap();

            let git = |args: &[&str]| {
                let status = Command::new("git")
                    .args(args)
                    .current_dir(home.join("repo"))
                    .env("GIT_CONFIG_GLOBAL", "/dev/null")
                    .status();
                assert!(status.unwrap().success(), "git {args:?}");
            };
            git(&["init", "-q", "-b", "main"]);
            git(&["config", "user.name", "Test"]);
            git(&["config", "user.email", "test@example.com"]);
            git(&["commit", "-q", "--allow-empty", "-m", "first"]);
            git(&["branch", "postil/r2-other"]);
            git(&["worktree", "add", "-q", "-b", "postil/r1-own", "../wt"]);
            // Removes the folder of the thread's branch, which its git may not make again.
            git(&["pack-refs", "--all"]);

            let worktree = home.join("wt");
            make_session_folders(&home, &worktree);
            make_branch_folders(&worktree);

            Some(Self {
                _listener: std::os::unix::net::UnixListener::bind(&socket).unwrap(),
                root,
                home,
                worktree,
                socket,
            })
        }

        fn profile(&self, read_only: bool, sign_in: SignIn) -> String {
            let host = Host {
                home: Some(&self.home),
                tmpdir: None,
                ssh_socket: Some(&self.socket),
            };

            build_profile(&self.worktree, host, read_only, sign_in).unwrap()
        }

        /// What the shell said when `script` failed under `profile`. It finds the home folder in
        /// `$H`, Claude's folder for the worktree in `$P` and the agent's socket in `$S`.
        fn refusal(&self, profile: &str, script: &str) -> Option<String> {
            let output = Command::new("/usr/bin/sandbox-exec")
                .args(["-p", profile, "/bin/sh", "-c", script])
                .current_dir(&self.worktree)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("H", &self.home)
                .env("P", claude_project_dir(&self.home, &self.worktree).unwrap())
                .env("S", &self.socket)
                .output()
                .unwrap();

            (!output.status.success()).then(|| String::from_utf8(output.stderr).unwrap())
        }

        fn can(&self, profile: &str, scripts: &[&str]) {
            for script in scripts {
                assert_eq!(self.refusal(profile, script), None, "must work: {script}");
            }
        }

        fn cannot(&self, profile: &str, scripts: &[&str]) {
            for script in scripts {
                let said = self.refusal(profile, script);
                assert!(
                    said.as_ref()
                        .is_some_and(|text| text.contains("Operation not permitted")),
                    "the sandbox must refuse: {script}\n{said:?}"
                );
            }
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for RealSandbox {
        fn drop(&mut self) {
            drop(std::fs::remove_file(&self.socket));
            drop(std::fs::remove_dir_all(&self.root));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn under_the_real_sandbox_an_agent_writes_its_sessions_and_nothing_else_of_its_own() {
        let Some(sandbox) = RealSandbox::new("home") else {
            return;
        };
        let profile = sandbox.profile(false, SignIn::Other);

        sandbox.can(
            &profile,
            &[
                r#"echo x > "$P/session.jsonl""#,
                r#"echo x > "$H/.codex/sessions/s""#,
                r#"echo x > "$H/.codex/state_5.sqlite-wal""#,
                r#"echo x > "$H/.grok/sessions/s""#,
                r#"cd "$H/.grok" && echo x > auth.json.tmp.1 && mv auth.json.tmp.1 auth.json"#,
                r#"echo x > "$H/.gemini/antigravity-cli/brain/b""#,
            ],
        );
        sandbox.cannot(
            &profile,
            &[
                r#"echo x > "$H/.claude/settings.json""#,
                r#"echo x > "$H/.claude/projects/other/s.jsonl""#,
                r#"mkdir "$P/memory""#,
                r#"mkdir "$P/MEMORY""#,
                r#"mv "$P" "$H/wt/moved""#,
                r#"mkdir "$H/.claude/rules""#,
                r#"mkdir "$H/.claude/shell-snapshots""#,
                r#"echo x > "$H/.codex/hooks.json""#,
                r#"echo x > "$H/.codex/plugins/p""#,
                r#"mkdir "$H/.codex/rules""#,
                r#"echo x > "$H/.codex/auth.json""#,
                r#"echo x > "$H/.grok/bin/grok""#,
                r#"mkdir "$H/.grok/plugins""#,
                r#"mv "$H/.grok/sessions" "$H/wt/moved""#,
                r#"echo x > "$H/.gemini/antigravity-cli/bin/agy""#,
            ],
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn under_the_real_sandbox_git_moves_only_the_threads_branch() {
        let Some(sandbox) = RealSandbox::new("git") else {
            return;
        };
        let profile = sandbox.profile(false, SignIn::Other);

        sandbox.can(
            &profile,
            &[
                "echo x > new.txt && git add new.txt && git commit -q -m own",
                "echo y > new.txt && git commit -q -a --amend -m again",
            ],
        );
        sandbox.cannot(
            &profile,
            &[
                "git update-ref refs/heads/main HEAD",
                "git update-ref refs/heads/postil/r2-other HEAD",
                "git update-ref refs/tags/v1 HEAD",
                "git branch new",
                "git pack-refs --all",
                r#"echo x > "$H/repo/.git/config""#,
                r#"mv "$H/wt" "$H/repo/.git/objects/wt""#,
            ],
        );

        let read_only = sandbox.profile(true, SignIn::Other);
        sandbox.can(&read_only, &[r#"git log -1 && echo x > "$P/s.jsonl""#]);
        sandbox.cannot(
            &read_only,
            &["echo x > new.txt", "git commit -q --allow-empty -m no"],
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn under_the_real_sandbox_only_claude_reads_the_keychain_and_none_reaches_the_ssh_agent() {
        let Some(sandbox) = RealSandbox::new("keys") else {
            return;
        };
        let connect =
            r#"perl -MIO::Socket::UNIX -e 'IO::Socket::UNIX->new(shift) or die "$!\n"' "$S""#;
        let keychain = r#"cat "$H/Library/Keychains/login.keychain-db""#;

        // Without a rule the socket answers.
        sandbox.can("(version 1)(allow default)", &[connect]);

        sandbox.cannot(&sandbox.profile(false, SignIn::Other), &[connect, keychain]);
        sandbox.cannot(
            &sandbox.profile(false, SignIn::CodexFile),
            &[connect, keychain],
        );
        let claude = sandbox.profile(false, SignIn::Keychain);
        sandbox.can(&claude, &[keychain]);
        sandbox.cannot(&claude, &[connect]);
    }
}
