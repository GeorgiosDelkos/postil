//! macOS Seatbelt (`sandbox-exec`) containment for untrusted agent checkouts.
//!
//! When Postil launches a coding agent in an untrusted thread (a GitHub pull request's checkout,
//! or work Autopilot launched), the agent binary itself runs outside ACP's permission callbacks
//! during startup
//! and tool execution. Wrapping the child process in `sandbox-exec` adds an OS-level boundary
//! that blocks reading sensitive user credentials (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`,
//! `~/.config/gh`, `~/.config/git`, `~/.config/gcloud`, `~/.azure`, `~/.config/hippius-mem`,
//! `~/.netrc`, `~/.git-credentials`, `~/.npmrc`, `~/.pypirc`, `~/.cargo/credentials*`,
//! `~/.docker/config.json`, plus `~/.codex/auth.json` for non-Codex agents), denies writing
//! persistent agent hook, skill, instruction, MCP, or auth configuration files under `$HOME`
//! (including `~/.codex/auth.json` and the `~/.gemini/antigravity` directory literal), redirects
//! npm/XDG caches to a Postil-owned untrusted cache directory, blocks
//! LaunchServices/AppleEvents/launchd escapes, keeps the SSH agent out of reach and, for every
//! agent but Claude and Antigravity, the Keychain, and restricts filesystem writes to the worktree
//! (excluding `.git` and git redirection/hook/config metadata), the branch it has checked out,
//! temporary folders, and the folders and files each agent keeps its sessions in.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Path to macOS's built-in Seatbelt wrapper binary.
const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// The credentials a shell may have exported, and the socket of its SSH agent, that an agent of an
/// untrusted checkout, and Postil's git there, are started without.
pub(crate) const INHERITED_SECRETS: [&str; 16] = [
    "SSH_AUTH_SOCK",
    "GH_TOKEN",
    "GITHUB_TOKEN",
    "GH_ENTERPRISE_TOKEN",
    "GITHUB_ENTERPRISE_TOKEN",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "AWS_SESSION_TOKEN",
    "AWS_PROFILE",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "NPM_TOKEN",
    "NODE_AUTH_TOKEN",
    "CARGO_REGISTRY_TOKEN",
    "PYPI_API_TOKEN",
    "TWINE_PASSWORD",
    "DOCKER_AUTH_CONFIG",
];

/// Sensitive directories under `$HOME` that an untrusted agent checkout must never read.
#[cfg(any(target_os = "macos", test))]
const DENIED_HOME_READ_DIRS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".config/gh",
    ".config/gcloud",
    ".azure",
    ".config/hippius-mem",
];

/// Git's own folder under `$HOME`, which an agent must never read either: it may hold
/// credentials beside the config, which Postil's own git needs ([`GitFence`]).
#[cfg(any(target_os = "macos", test))]
const GIT_CONFIG_DIR: &str = ".config/git";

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

/// The folder under `$HOME` that every sandboxed agent may write: Postil's own for such runs, where
/// `NPM_CONFIG_CACHE` and `XDG_CACHE_HOME` point so that untrusted runs never poison `~/.npm/_npx`
/// or `~/.cache/pre-commit`.
#[cfg(any(target_os = "macos", test))]
const SANDBOX_CACHE: &str = ".postil/sandbox-cache";

/// The longest name Claude gives a project's folder in full, in characters; it cuts a longer one
/// and adds a hash.
#[cfg(any(target_os = "macos", test))]
const CLAUDE_PROJECT_NAME_LIMIT: usize = 200;

/// Persistent agent configuration, instruction, and MCP files under `$HOME` whose writes are
/// denied AFTER [`session_folders`] so a malicious PR agent cannot plant hooks, skills, or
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
/// writes after [`session_folders`]. None is inside an allowed folder: they are a second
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
    /// An untrusted thread's worktree: blocks credential reads and persistent home config writes,
    /// while allowing writes to `cwd` (and linked worktree git metadata excluding hooks/config).
    UntrustedWorktree,
    /// Strictly read-only repository inspection (background Hub issue evaluation, an issue's
    /// planning stages): blocks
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

/// Whether an agent started in `mode` runs in the sandbox, `POSTIL_NO_SANDBOX` being
/// `no_sandbox`.
#[cfg(any(target_os = "macos", test))]
fn wraps(mode: SandboxMode, no_sandbox: Option<&OsStr>) -> bool {
    mode != SandboxMode::None && !is_sandbox_disabled(no_sandbox)
}

/// Whether `program` with `args`, started in `mode` by [`agent_command`], is Claude in Postil's
/// sandbox. Claude Code's own sandbox cannot start inside it, so that one is to be off there. No
/// agent of a test is sandboxed: this says whether it would have been.
pub(crate) fn wraps_claude(program: &str, args: &[&str], mode: SandboxMode) -> bool {
    #[cfg(any(target_os = "macos", test))]
    {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();

        wraps(mode, std::env::var_os("POSTIL_NO_SANDBOX").as_deref())
            && AgentKind::of(Path::new(program), &args) == AgentKind::Claude
    }

    #[cfg(not(any(target_os = "macos", test)))]
    {
        let _ = (program, args, mode);

        false
    }
}

/// What an agent works on.
#[derive(Debug, Clone, Copy)]
#[cfg(any(target_os = "macos", test))]
struct Work<'a> {
    worktree: &'a Path,
    /// Whether it may write nothing of the worktree.
    read_only: bool,
    /// The thread's branch (`postil/r3-fix`), which a commit moves; `None` leaves every ref shut.
    branch: Option<&'a str>,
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

/// The programs that start another one named by an argument.
#[cfg(any(target_os = "macos", test))]
const LAUNCHERS: &[&str] = &[
    "npx", "npm", "pnpx", "pnpm", "yarn", "bunx", "bun", "node", "deno", "env", "uvx",
];

/// The agent a command launches, which decides what of the home folder [`build_profile`] opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(target_os = "macos", test))]
enum AgentKind {
    /// Signs in through the Keychain, with `/usr/bin/security`.
    Claude,
    /// Signs in from `~/.codex/auth.json`.
    Codex,
    Grok,
    /// Signs in through the Keychain, with `/usr/bin/security`, as Claude does.
    Antigravity,
    OpenCode,
    /// One Postil does not know, which gets no folder of its own.
    Other,
}

#[cfg(any(target_os = "macos", test))]
impl AgentKind {
    /// The agent `program` is, or, when it only starts other programs (`npx`), the first of
    /// `args` that names one. No other argument counts: `opencode --model xai/grok-5` is
    /// OpenCode, and gets nothing of Grok's.
    fn of(program: &Path, args: &[OsString]) -> Self {
        let name = |word: &Path| Some(word.file_name()?.to_str()?.to_ascii_lowercase());
        let Some(program) = name(program) else {
            return Self::Other;
        };

        let own = Self::named(&program);
        if own != Self::Other || !LAUNCHERS.contains(&program.as_str()) {
            return own;
        }

        args.iter()
            .filter_map(|arg| name(Path::new(arg)))
            .map(|arg| Self::named(&arg))
            .find(|agent| *agent != Self::Other)
            .unwrap_or(Self::Other)
    }

    /// The agent named by `name`, the last part of a program's path or of an adapter's package
    /// (`@agentclientprotocol/claude-agent-acp`), in lowercase.
    fn named(name: &str) -> Self {
        if name.contains("codex") {
            Self::Codex
        } else if name.contains("claude") {
            Self::Claude
        } else if name.contains("grok") {
            Self::Grok
        } else if name.contains("opencode") {
            Self::OpenCode
        } else if name == "agy" || name.contains("antigravity") {
            Self::Antigravity
        } else {
            Self::Other
        }
    }

    /// Whether the agent's sign-in is in the Keychain, whose files it must then read. Without them
    /// `/usr/bin/security` finds no item, and the agent asks for a sign-in the engineer has.
    const fn signs_in_through_keychain(self) -> bool {
        matches!(self, Self::Claude | Self::Antigravity)
    }

    /// The folders under `$HOME` the agent writes its sessions and logs into, beside Claude's
    /// ([`claude_project_dir`]).
    ///
    /// Named one by one, never the agent's whole folder: beside its sessions an agent keeps
    /// programs, plugins, hooks, rules, memory and shell snapshots there, which a later trusted
    /// run loads or executes. It does without what it cannot write (docs/design.md, "The
    /// sandbox's writable paths", says what was seen to work).
    const fn session_folders(self) -> &'static [&'static str] {
        match self {
            Self::Claude | Self::Other => &[],
            Self::Codex => &[".codex/sessions", ".codex/log"],
            Self::Grok => &[".grok/sessions", ".grok/logs", ".grok/memtrace"],
            Self::Antigravity => &[
                ".gemini/antigravity-cli/annotations",
                ".gemini/antigravity-cli/brain",
                ".gemini/antigravity-cli/conversations",
                ".gemini/antigravity-cli/crashes",
                ".gemini/antigravity-cli/implicit",
                ".gemini/antigravity-cli/log",
            ],
            // Not its snapshots, which are git folders with a config of their own that a trusted
            // run uses: they are off in the sandbox (`acp::opencode::without_snapshots`).
            Self::OpenCode => &[".local/share/opencode/log"],
        }
    }

    /// The starts of the names of the state files under `$HOME` the agent writes: a database with
    /// its version number and its `-wal` and `-shm` files, the id Codex opens to write at every
    /// start, and Grok's sign-in with its lock and the temporary file it is replaced from. Grok
    /// must save a sign-in it renewed, since the renewal may end the old one everywhere.
    const fn state_files(self) -> &'static [&'static str] {
        match self {
            Self::Claude | Self::Other => &[],
            Self::Codex => &[
                ".codex/goals_",
                ".codex/installation_id",
                ".codex/logs_",
                ".codex/state_",
            ],
            Self::Grok => &[".grok/auth.json"],
            Self::Antigravity => &[".gemini/antigravity-cli/conversation_summaries.db"],
            Self::OpenCode => &[".local/share/opencode/opencode.db"],
        }
    }
}

/// Builds a `Command` that executes `program` with `args`, wrapping it in macOS Seatbelt
/// (`sandbox-exec`) when `mode != SandboxMode::None` and sandboxing is not disabled
/// (`POSTIL_NO_SANDBOX=1` or `#[cfg(test)]`).
///
/// `branch` is the thread's, the one branch an agent of an untrusted checkout may move.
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
    branch: Option<&str>,
) -> std::io::Result<Command>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    #[cfg(all(target_os = "macos", not(test)))]
    if wraps(mode, std::env::var_os("POSTIL_NO_SANDBOX").as_deref()) {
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

        let agent = AgentKind::of(program, &collected_args);
        let work = Work {
            worktree: cwd,
            read_only: mode == SandboxMode::ReadOnly,
            branch: branch.filter(|branch| is_thread_branch(branch)),
        };
        make_session_folders(&home, work, agent);
        make_branch_folders(work);

        let profile = build_profile(
            work,
            Host {
                home: Some(&home),
                tmpdir: tmpdir.as_deref(),
                ssh_socket: ssh_socket.as_deref(),
            },
            agent,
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
    let _ = (cwd, mode, branch);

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
///   and Postil's untrusted cache under `home`, and — unless `work.read_only` is true —
///   `worktree`, linked worktree git metadata, the shared objects and the worktree's own branch,
/// - Deny moving an allowed folder itself, which would open what is denied inside it,
/// - Explicitly deny writing `<worktree>/.git`, `<gitdir>/{hooks,config,config.worktree,
///   commondir,gitdir}`, and `<common>/{hooks,config,refs/replace}` (using canonical parent paths
///   so missing files are still covered even under `/var` or relative `commondir`),
/// - Explicitly deny writing persistent agent config/hook/instruction/MCP paths under `host.home`,
/// - Explicitly deny reading credential stores under `home` (both raw and canonicalized paths to
///   block symlink bypasses),
/// - Deny connecting to the SSH agent, at `host.ssh_socket` and where such agents usually listen,
/// - Deny the Keychain, unless `agent` signs in through it (Claude and Antigravity),
/// - Deny `lsopen`, `appleevent-send`, and launching `/bin/launchctl`, `/usr/bin/open`, and
///   `/usr/bin/osascript` to block out-of-sandbox execution via LaunchServices/launchd.
#[cfg(any(target_os = "macos", test))]
fn build_profile(work: Work<'_>, host: Host<'_>, agent: AgentKind) -> std::io::Result<String> {
    let Work {
        worktree,
        read_only,
        branch,
    } = work;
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
    let linked_git = if read_only {
        None
    } else {
        linked_worktree_git_dirs(worktree)
    };

    // 1. Emit ALL allow rules before any deny rules (Seatbelt uses last-match precedence, so a
    //    `TMPDIR` or `HOME` allow emitted later would override earlier denies).
    if !read_only {
        push_worktree_allows(&mut lines, &worktree_real, linked_git.as_ref(), branch)?;
    }

    if let Some(tmp) = host.tmpdir {
        push_allow_write(&mut lines, "subpath", canonical_or_raw(tmp))?;
    }

    let home_real = host.home.map(canonical_or_raw);
    if let Some(home_real) = &home_real {
        for folder in session_folders(Path::new(home_real), work, agent) {
            push_allow_write(&mut lines, "subpath", folder)?;
        }

        for start in agent.state_files() {
            push_allow_write(&mut lines, "prefix", Path::new(home_real).join(start))?;
        }
    }

    // 2. Emit ALL deny rules LAST so no earlier allow (including `/tmp`, `TMPDIR`, worktree, or
    //    a session folder) can override them.
    if read_only {
        push_deny_rule(&mut lines, "file-write*", "subpath", worktree)?;
    } else {
        push_worktree_denies(&mut lines, worktree, &worktree_real, linked_git.as_ref())?;
        if let Some((gitdir, _)) = &linked_git {
            push_git_denies(&mut lines, gitdir, &["postil"], &[])?;
        }
    }

    if let Some(home_real) = &home_real {
        for folder in session_folders(Path::new(home_real), work, agent) {
            push_deny_rule(&mut lines, "file-write*", "literal", &folder)?;
        }

        // Claude reads a project's memory at the start of every later session there. Any case, as
        // on the disk, and no full path: Seatbelt refuses a string over 1020 bytes, which a
        // project's folder reaches when each letter is written in both cases.
        lines.push(
            "(deny file-write* (regex #\"/\\.claude/projects/[^/]+/[mM][eE][mM][oO][rR][yY](/|$)\"))"
                .to_owned(),
        );

        push_home_denies(&mut lines, home_real, agent)?;
    }

    push_ssh_agent_denies(&mut lines, home_real.as_deref(), host.ssh_socket)?;

    push_launch_denies(&mut lines);

    Ok(lines.join("\n"))
}

/// Blocks launching unsandboxed processes via `LaunchServices`, `AppleEvents`, or launchd.
#[cfg(any(target_os = "macos", test))]
fn push_launch_denies(lines: &mut Vec<String>) {
    lines.push("(deny lsopen)".to_owned());
    lines.push("(deny appleevent-send)".to_owned());
    lines.push(
        "(deny process-exec (literal \"/bin/launchctl\") (literal \"/usr/bin/open\") \
         (literal \"/usr/bin/osascript\"))"
            .to_owned(),
    );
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

        // Nor may it be moved to where no rule names it, with a folder it is in; for one named
        // through a link, that goes for the socket itself too.
        for spelled in raw_and_canonical(socket) {
            for part in Path::new(&spelled).ancestors() {
                push_deny_rule(lines, "file-write*", "literal", part)?;
            }
        }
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

/// The folders under `home` that `agent` may write as it does `work`. Claude keeps a session with
/// its project, which for work that only reads may be the engineer's own checkout: such work
/// starts anew each time, so it gets no folder there.
#[cfg(any(target_os = "macos", test))]
fn session_folders(home: &Path, work: Work<'_>, agent: AgentKind) -> Vec<PathBuf> {
    let claudes = (agent == AgentKind::Claude && !work.read_only)
        .then(|| claude_project_dir(home, work.worktree))
        .flatten();

    std::iter::once(&SANDBOX_CACHE)
        .chain(agent.session_folders())
        .map(|rel| home.join(rel))
        .chain(claudes)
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

/// Makes the session folders that are missing: the profile denies writing the folders themselves,
/// so the agent cannot. A failure is left to the agent, which then does without.
#[cfg(target_os = "macos")]
fn make_session_folders(home: &Path, work: Work<'_>, agent: AgentKind) {
    use std::os::unix::fs::DirBuilderExt as _;

    for folder in session_folders(home, work, agent) {
        drop(
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(folder),
        );
    }
}

#[cfg(any(target_os = "macos", test))]
fn push_worktree_allows(
    lines: &mut Vec<String>,
    worktree_real: &str,
    linked_git: Option<&(PathBuf, Option<PathBuf>)>,
    branch: Option<&str>,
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

    // Of the refs all worktrees share, a commit here moves only the thread's branch. Git also
    // takes the lock of the packed refs, which it does not write, and complains when it cannot.
    if let Some(branch) = branch {
        for file in [
            format!("refs/heads/{branch}"),
            format!("refs/heads/{branch}.lock"),
            format!("logs/refs/heads/{branch}"),
            "packed-refs.lock".to_owned(),
        ] {
            push_allow_write(lines, "literal", common_real.join(file))?;
        }
    }

    Ok(())
}

/// Whether `branch` is one Postil makes for a thread (`postil/r3-fix`): no other is an agent's
/// to move.
#[cfg(any(target_os = "macos", test))]
fn is_thread_branch(branch: &str) -> bool {
    branch
        .strip_prefix("postil/")
        .is_some_and(|name| name.split('/').all(|part| !matches!(part, "" | "." | "..")))
}

/// Makes the folders git keeps the thread's branch and its log in, when they are missing: git
/// removes them once their refs are packed, and the profile does not let the agent's git make
/// them again. A failure is left to git, which then names the folder.
#[cfg(target_os = "macos")]
fn make_branch_folders(work: Work<'_>) {
    let Some(branch) = work.branch.filter(|_| !work.read_only) else {
        return;
    };
    let Some((_, Some(common))) = linked_worktree_git_dirs(work.worktree) else {
        return;
    };

    for kept_in in ["refs/heads", "logs/refs/heads"] {
        if let Some(folder) = common.join(kept_in).join(branch).parent() {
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
        push_git_denies(
            lines,
            common,
            &["hooks", "refs/replace"],
            &["config", "objects"],
        )?;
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
    agent: AgentKind,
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

    push_credential_denies(lines, home)?;
    push_deny_rule(lines, "file-read*", "subpath", &home.join(GIT_CONFIG_DIR))?;

    // Without its files the Keychain holds nothing for `/usr/bin/security` or any other program.
    // Its service stays reachable, since Codex loads the certificates it trusts through it.
    if !agent.signs_in_through_keychain() {
        push_deny_rule(
            lines,
            "file-read*",
            "subpath",
            &home.join("Library/Keychains"),
        )?;
    }

    if agent != AgentKind::Codex {
        push_deny_rule(
            lines,
            "file-read*",
            "literal",
            &home.join(".codex/auth.json"),
        )?;
    }

    Ok(())
}

/// Denies reading [`DENIED_HOME_READ_DIRS`] and [`DENIED_HOME_READ_FILES`] of `home` (both raw and
/// canonical paths so symlinked dotfiles like `~/.ssh -> ~/dotfiles/ssh` are also blocked).
#[cfg(any(target_os = "macos", test))]
fn push_credential_denies(lines: &mut Vec<String>, home: &Path) -> std::io::Result<()> {
    for rel in DENIED_HOME_READ_DIRS {
        push_deny_rule(lines, "file-read*", "subpath", &home.join(rel))?;
    }

    for rel in DENIED_HOME_READ_FILES {
        push_deny_rule(lines, "file-read*", "literal", &home.join(rel))?;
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

/// What Postil's own git runs inside in the worktree of an untrusted thread: it writes only that
/// worktree, its git record, the shared objects, the thread's own branch and temporary folders,
/// and neither reads the credentials nor reaches the services an agent there may not. The thread's
/// agent may write the git files there, and may still run as Postil commits: a link or a ref it
/// puts in git's way, or a program there that a filter of the engineer's runs, then does nothing
/// the agent could not do itself.
#[derive(Debug)]
pub(crate) struct GitFence {
    profile: String,
}

impl GitFence {
    /// The fence around `worktree`, a linked one of a thread on `branch`. `None` where there is
    /// none to put up: off macOS, with `POSTIL_NO_SANDBOX` set, and, for a test, inside another
    /// sandbox, as macOS nests none.
    ///
    /// # Errors
    ///
    /// When there should be one and there is not: `worktree` is not a linked one, `branch` is
    /// not a thread's, a path holds a control character, `HOME` is unset, or `sandbox-exec` is
    /// missing.
    #[cfg(target_os = "macos")]
    pub(crate) fn around(worktree: &Path, branch: &str) -> std::io::Result<Option<Self>> {
        if is_sandbox_disabled(std::env::var_os("POSTIL_NO_SANDBOX").as_deref()) {
            return Ok(None);
        }

        #[cfg(test)]
        if !sandbox_works() {
            return Ok(None);
        }

        let refuse = |why| Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, why));
        if !Path::new(SANDBOX_EXEC).is_file() {
            return refuse("macOS Seatbelt (/usr/bin/sandbox-exec) is unavailable");
        }
        if !is_thread_branch(branch) {
            return refuse("an untrusted worktree's branch must be one of Postil's");
        }

        let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
        let Some(home) = set("HOME") else {
            return refuse("HOME is unset, so its credentials cannot be closed to git");
        };

        make_branch_folders(Work {
            worktree,
            read_only: false,
            branch: Some(branch),
        });

        Self::of(
            worktree,
            branch,
            Host {
                home: Some(Path::new(&home)),
                tmpdir: set("TMPDIR").as_deref().map(Path::new),
                ssh_socket: set("SSH_AUTH_SOCK").as_deref().map(Path::new),
            },
        )
        .map(Some)
    }

    /// The fence around `worktree` on `branch`, on the engineer's `host`.
    #[cfg(target_os = "macos")]
    fn of(worktree: &Path, branch: &str, host: Host<'_>) -> std::io::Result<Self> {
        let linked_git = linked_worktree_git_dirs(worktree);
        let Some((_, Some(common))) = &linked_git else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "an untrusted worktree must be a linked one",
            ));
        };

        let worktree_real = canonical_or_raw(worktree);
        let mut lines = vec![
            "(version 1)".to_owned(),
            "(allow default)".to_owned(),
            "(deny file-write* (subpath \"/\"))".to_owned(),
            "(allow file-write* (subpath \"/dev\"))".to_owned(),
        ];

        // Open to the agent too; a filter that git runs on a file may work in one.
        for folder in ["/private/tmp", "/private/var/folders"] {
            push_allow_write(&mut lines, "subpath", folder)?;
        }

        if let Some(tmp) = host.tmpdir {
            push_allow_write(&mut lines, "subpath", canonical_or_raw(tmp))?;
        }

        push_worktree_allows(
            &mut lines,
            &worktree_real,
            linked_git.as_ref(),
            Some(branch),
        )?;

        // Where Postil keeps what it took back, and git-lfs the files a commit adds.
        let common = PathBuf::from(canonical_or_raw(common));
        for folder in ["refs/postil", "logs/refs/postil", "lfs"] {
            push_allow_write(&mut lines, "subpath", common.join(folder))?;
        }

        push_worktree_denies(&mut lines, worktree, &worktree_real, linked_git.as_ref())?;

        let home_real = host.home.map(canonical_or_raw);
        if let Some(home) = home_real.as_deref().map(Path::new) {
            push_credential_denies(&mut lines, home)?;
            push_deny_rule(
                &mut lines,
                "file-read*",
                "subpath",
                &home.join("Library/Keychains"),
            )?;
            for file in [".codex/auth.json", ".config/git/credentials"] {
                push_deny_rule(&mut lines, "file-read*", "literal", &home.join(file))?;
            }
        }
        push_ssh_agent_denies(&mut lines, home_real.as_deref(), host.ssh_socket)?;
        push_launch_denies(&mut lines);

        Ok(Self {
            profile: lines.join("\n"),
        })
    }

    /// No fence: there is no Seatbelt off macOS.
    #[cfg(not(target_os = "macos"))]
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the macOS build fails when the fence cannot be put up"
    )]
    pub(crate) fn around(_worktree: &Path, _branch: &str) -> std::io::Result<Option<Self>> {
        Ok(None)
    }

    /// `program` inside the fence, with no arguments yet.
    pub(crate) fn command(&self, program: &str) -> Command {
        let mut command = Command::new(SANDBOX_EXEC);
        command.args(["-p", &self.profile, "--", program]);
        for secret in INHERITED_SECRETS {
            command.env_remove(secret);
        }
        // The worktree was checked out with git-lfs's pointers in place of its files
        // (`Repo::add_worktree_untrusted`), and there is no signing in to fetch them here.
        command.env("GIT_LFS_SKIP_SMUDGE", "1");

        command
    }
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) use tests::sandbox_works;

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether `sandbox-exec` works here, asked once: not inside another sandbox. In CI it must.
    #[cfg(target_os = "macos")]
    pub(crate) fn sandbox_works() -> bool {
        static WORKS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

        *WORKS.get_or_init(|| {
            let works = Command::new(SANDBOX_EXEC)
                .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
                .output()
                .is_ok_and(|output| output.status.success());
            assert!(
                works || std::env::var_os("CI").is_none(),
                "sandbox-exec must work"
            );

            works
        })
    }

    fn host<'a>(home: Option<&'a str>, tmpdir: &'a Path) -> Host<'a> {
        Host {
            home: home.map(Path::new),
            tmpdir: Some(tmpdir),
            ssh_socket: None,
        }
    }

    fn work(worktree: &Path) -> Work<'_> {
        Work {
            worktree,
            read_only: false,
            branch: None,
        }
    }

    #[test]
    fn seatbelt_profile_denies_credentials_and_agent_configs_and_restricts_writes() {
        let profile = build_profile(
            work(Path::new("/Users/dev/.postil/worktrees/pr-42")),
            host(Some("/Users/dev"), Path::new("/var/folders/ab/tmp")),
            AgentKind::Other,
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

        // Persistent agent configs must be denied AFTER every allow.
        let last_allow = profile.rfind("(allow ").unwrap();

        let deny_claude_settings = profile
            .find("(deny file-write* (literal \"/Users/dev/.claude/settings.json\"))")
            .unwrap();

        let deny_claude_md = profile
            .find("(deny file-write* (literal \"/Users/dev/.claude/CLAUDE.md\"))")
            .unwrap();

        let deny_mcp = profile
            .find("(deny file-write* (literal \"/Users/dev/.gemini/antigravity/mcp_config.json\"))")
            .unwrap();

        assert!(deny_claude_settings > last_allow);
        assert!(deny_claude_md > last_allow);
        assert!(deny_mcp > last_allow);

        // Codex itself is allowed to read `~/.codex/auth.json` but still denied writing it.
        let codex_profile = build_profile(
            work(Path::new("/Users/dev/.postil/worktrees/pr-42")),
            host(Some("/Users/dev"), Path::new("/var/folders/ab/tmp")),
            AgentKind::Codex,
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
            work(Path::new("/Users/dev/.postil/worktrees/pr-42")),
            host(Some("/Users/dev"), Path::new("/var/folders/ab/tmp")),
            AgentKind::Other,
        )
        .unwrap();
        let last_allow = profile.rfind("(allow ").unwrap();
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
            assert!(pos > last_allow, "{expected}");
        }
    }

    #[test]
    fn seatbelt_profile_denies_hooks_and_config_in_non_linked_git_directory() {
        let dir = crate::testing::TempDir::new("sandbox-regular-git");
        let repo = dir.path().join("repo");
        let dot_git = repo.join(".git");
        std::fs::create_dir_all(&dot_git).unwrap();

        let profile = build_profile(work(&repo), host(None, dir.path()), AgentKind::Other).unwrap();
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
            build_profile(work(&worktree), host(None, dir.path()), AgentKind::Other).unwrap();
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
            Work {
                read_only: true,
                ..work(&repo)
            },
            host(Some("/Users/dev"), dir.path()),
            AgentKind::Other,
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

    /// Claude's own sandbox is turned off only where Postil's holds it, never where neither would.
    #[test]
    fn only_a_mode_that_is_not_turned_off_wraps_an_agent() {
        for mode in [SandboxMode::UntrustedWorktree, SandboxMode::ReadOnly] {
            assert!(wraps(mode, None), "{mode:?}");
            assert!(wraps(mode, Some(OsStr::new("0"))), "{mode:?}");
            assert!(!wraps(mode, Some(OsStr::new("1"))), "{mode:?}");
        }
        assert!(!wraps(SandboxMode::None, None));
    }

    #[test]
    fn a_command_is_told_by_the_agent_it_names() {
        for (command, agent) in [
            (
                "npx -y @agentclientprotocol/claude-agent-acp",
                AgentKind::Claude,
            ),
            ("/opt/homebrew/bin/claude", AgentKind::Claude),
            ("npx -y @zed-industries/codex-acp", AgentKind::Codex),
            // The copies Postil keeps and starts in place of `npx` (`adapters.rs`).
            (
                "/Users/dev/.postil/adapters/claude-agent-acp/0.120.1/node_modules/.bin/claude-agent-acp",
                AgentKind::Claude,
            ),
            (
                "/Users/dev/.postil/adapters/codex-acp/0.16.0/node_modules/.bin/codex-acp",
                AgentKind::Codex,
            ),
            ("/Users/claude/.grok/bin/grok agent stdio", AgentKind::Grok),
            ("/Users/dev/.local/bin/agy acp", AgentKind::Antigravity),
            ("opencode acp", AgentKind::OpenCode),
            ("/Users/codex/bin/helper legacy", AgentKind::Other),
            // A model's name is not the agent's.
            ("agy --model claude-opus-5", AgentKind::Antigravity),
            ("opencode acp --model xai/grok-5", AgentKind::OpenCode),
            ("npx -y opencode-ai --model claude-5", AgentKind::OpenCode),
            ("helper --model claude-5", AgentKind::Other),
        ] {
            let mut words = command.split(' ');
            let program = Path::new(words.next().unwrap());
            let args: Vec<OsString> = words.map(OsString::from).collect();
            assert_eq!(AgentKind::of(program, &args), agent, "{command}");
        }
    }

    /// An agent gets its own folders only, and Claude none for work that only reads.
    #[test]
    fn an_agent_may_write_only_its_own_folders() {
        let home = Path::new("/Users/dev");
        let folders = |work, agent| {
            session_folders(home, work, agent)
                .iter()
                .map(|folder| folder.strip_prefix(home).unwrap().display().to_string())
                .collect::<Vec<_>>()
        };
        let writes = work(Path::new("/w"));
        let reads = Work {
            read_only: true,
            ..writes
        };

        assert_eq!(folders(writes, AgentKind::Other), [SANDBOX_CACHE]);
        assert_eq!(
            folders(writes, AgentKind::Claude),
            [SANDBOX_CACHE, ".claude/projects/-w"]
        );
        assert_eq!(folders(reads, AgentKind::Claude), [SANDBOX_CACHE]);
        assert_eq!(
            folders(reads, AgentKind::Codex),
            [SANDBOX_CACHE, ".codex/sessions", ".codex/log"]
        );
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
    fn only_a_branch_of_a_thread_is_opened() {
        assert!(is_thread_branch("postil/r3-fix"));
        for other in ["main", "postil", "postil/", "postil/../main", "postil//x"] {
            assert!(!is_thread_branch(other), "{other}");
        }
    }

    /// A home folder, a repository with a thread's worktree, and an agent's socket, made to run
    /// commands over under the real `sandbox-exec`.
    #[cfg(target_os = "macos")]
    struct RealSandbox {
        /// Holds `home`.
        root: PathBuf,
        home: PathBuf,
        worktree: PathBuf,
        /// Holds the socket.
        socket_folder: PathBuf,
        socket: PathBuf,
    }

    #[cfg(target_os = "macos")]
    impl RealSandbox {
        /// `None`, saying so, where nothing can be tested: inside another sandbox, as macOS nests
        /// none, and with the build folder in a temporary folder, which every profile opens.
        fn new(name: &str) -> Option<Self> {
            if !sandbox_works() {
                eprintln!("skipped: sandbox-exec does not work here, as inside another sandbox");

                return None;
            }

            let program = std::env::current_exe().unwrap().canonicalize().unwrap();
            if ["/private/tmp", "/private/var/folders"]
                .iter()
                .any(|open| program.starts_with(open))
            {
                eprintln!("skipped: the build folder is in a temporary folder");

                return None;
            }

            let id = format!("{name}-{}", std::process::id());
            let root = program.with_file_name(format!("sandbox-{id}"));
            let home = root.join("home");
            // A socket's path holds 104 bytes at most, too few beside the home folder.
            let socket_folder = PathBuf::from(format!("/private/tmp/postil-{id}"));
            let sandbox = Self {
                worktree: home.join("wt"),
                socket: socket_folder.join("in/agent.sock"),
                socket_folder,
                root,
                home,
            };
            sandbox.fill();

            Some(sandbox)
        }

        fn fill(&self) {
            for folder in [
                ".claude/projects/other",
                ".codex/plugins",
                ".gemini/antigravity-cli/bin",
                ".config/git",
                ".grok/bin",
                ".ssh",
                "Library/Keychains",
                "repo",
            ] {
                std::fs::create_dir_all(self.home.join(folder)).unwrap();
            }
            std::fs::write(self.home.join("Library/Keychains/login.keychain-db"), "x").unwrap();
            for file in [".ssh/key", ".config/git/credentials", ".config/git/ignore"] {
                std::fs::write(self.home.join(file), "x").unwrap();
            }
            std::fs::create_dir_all(self.socket.parent().unwrap()).unwrap();

            let repo = self.home.join("repo");
            for args in [
                "init -q -b main",
                "config user.name Test",
                "config user.email test@example.com",
                "commit -q --allow-empty -m first",
                "branch postil/r2-other",
                "worktree add -q -b postil/r1-own ../wt",
                // Removes the folder of the thread's branch, which its git may not make again.
                "pack-refs --all",
            ] {
                let status = Self::clean_of_git(Command::new("git"))
                    .args(args.split(' '))
                    .current_dir(&repo)
                    .status();
                assert!(status.unwrap().success(), "git {args}");
            }

            make_branch_folders(self.work(false));
        }

        /// `command` with no repository, index or config of whoever runs the tests.
        fn clean_of_git(mut command: Command) -> Command {
            for name in [
                "GIT_DIR",
                "GIT_WORK_TREE",
                "GIT_COMMON_DIR",
                "GIT_INDEX_FILE",
            ] {
                command.env_remove(name);
            }
            command.env("GIT_CONFIG_GLOBAL", "/dev/null");

            command
        }

        fn work(&self, read_only: bool) -> Work<'_> {
            Work {
                worktree: &self.worktree,
                read_only,
                branch: Some("postil/r1-own"),
            }
        }

        fn profile(&self, read_only: bool, agent: AgentKind) -> String {
            let host = Host {
                home: Some(&self.home),
                tmpdir: None,
                ssh_socket: Some(&self.socket),
            };
            make_session_folders(&self.home, self.work(read_only), agent);

            build_profile(self.work(read_only), host, agent).unwrap()
        }

        /// Whether `script` worked under `profile`, and what it complained of. It finds the home
        /// folder in `$H`, Claude's folder for the worktree in `$P` and the agent's socket in `$S`.
        fn run(&self, profile: &str, script: &str) -> (bool, String) {
            let output = Self::clean_of_git(Command::new("/usr/bin/sandbox-exec"))
                .args(["-p", profile, "/bin/sh", "-c", script])
                .current_dir(&self.worktree)
                .env("H", &self.home)
                .env("P", claude_project_dir(&self.home, &self.worktree).unwrap())
                .env("S", &self.socket)
                .output()
                .unwrap();

            let complaint = String::from_utf8(output.stderr).unwrap();

            (output.status.success(), complaint)
        }

        fn can(&self, profile: &str, scripts: &[&str]) {
            for script in scripts {
                let quietly = (true, String::new());
                assert_eq!(self.run(profile, script), quietly, "must work: {script}");
            }
        }

        fn cannot(&self, profile: &str, scripts: &[&str]) {
            for script in scripts {
                let (worked, said) = self.run(profile, script);
                assert!(
                    !worked && said.contains("Operation not permitted"),
                    "the sandbox must refuse: {script}\n{said}"
                );
            }
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for RealSandbox {
        fn drop(&mut self) {
            drop(std::fs::remove_dir_all(&self.socket_folder));
            drop(std::fs::remove_dir_all(&self.root));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn under_the_real_sandbox_an_agent_writes_its_sessions_and_nothing_else_of_its_own() {
        let Some(sandbox) = RealSandbox::new("home") else {
            return;
        };
        let agents: [(AgentKind, &[&str], &[&str]); 4] = [
            (
                AgentKind::Claude,
                &[r#"echo x > "$P/session.jsonl""#],
                &[
                    r#"echo x > "$H/.claude/settings.json""#,
                    r#"echo x > "$H/.claude/projects/other/s.jsonl""#,
                    r#"mkdir "$P/memory""#,
                    r#"mkdir "$P/MEMORY""#,
                    r#"mv "$P" "$H/wt/moved""#,
                    r#"mkdir "$H/.claude/rules""#,
                    r#"mkdir "$H/.claude/shell-snapshots""#,
                ],
            ),
            (
                AgentKind::Codex,
                &[
                    r#"echo x > "$H/.codex/sessions/s""#,
                    r#"echo x > "$H/.codex/state_5.sqlite-wal""#,
                ],
                &[
                    r#"echo x > "$H/.codex/hooks.json""#,
                    r#"echo x > "$H/.codex/plugins/p""#,
                    r#"mkdir "$H/.codex/rules""#,
                    r#"echo x > "$H/.codex/auth.json""#,
                    r#"echo x > "$H/.grok/auth.json""#,
                ],
            ),
            (
                AgentKind::Grok,
                &[
                    r#"echo x > "$H/.grok/sessions/s""#,
                    r#"cd "$H/.grok" && echo x > auth.json.tmp.1 && mv auth.json.tmp.1 auth.json"#,
                ],
                &[
                    r#"echo x > "$H/.grok/bin/grok""#,
                    r#"mkdir "$H/.grok/plugins""#,
                    r#"mv "$H/.grok/sessions" "$H/wt/moved""#,
                ],
            ),
            (
                AgentKind::Antigravity,
                &[r#"echo x > "$H/.gemini/antigravity-cli/brain/b""#],
                &[r#"echo x > "$H/.gemini/antigravity-cli/bin/agy""#],
            ),
        ];

        for (agent, allowed, refused) in agents {
            let profile = sandbox.profile(false, agent);
            sandbox.can(&profile, allowed);
            sandbox.cannot(&profile, refused);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn under_the_real_sandbox_git_moves_only_the_threads_branch() {
        let Some(sandbox) = RealSandbox::new("git") else {
            return;
        };
        let profile = sandbox.profile(false, AgentKind::Other);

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
                r#"mkdir "$(git rev-parse --absolute-git-dir)/postil""#,
                r#"mv "$H/repo/.git/objects" "$H/wt/moved""#,
                r#"mv "$H/wt" "$H/repo/.git/objects/wt""#,
            ],
        );

        let read_only = sandbox.profile(true, AgentKind::Codex);
        sandbox.can(
            &read_only,
            &[r#"git log -1 && echo x > "$H/.codex/sessions/s""#],
        );
        sandbox.cannot(
            &read_only,
            &["echo x > new.txt", "git commit -q --allow-empty -m no"],
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn in_its_fence_postil_s_git_reads_no_credentials_and_may_use_temporary_folders() {
        let Some(sandbox) = RealSandbox::new("fence") else {
            return;
        };
        let host = Host {
            home: Some(&sandbox.home),
            tmpdir: None,
            ssh_socket: Some(&sandbox.socket),
        };
        let fence = GitFence::of(&sandbox.worktree, "postil/r1-own", host).unwrap();
        let _listener = std::os::unix::net::UnixListener::bind(&sandbox.socket).unwrap();

        sandbox.can(
            &fence.profile,
            &[
                r#"cat "$H/.config/git/ignore" > /dev/null"#,
                "echo '* filter=f' > .gitattributes && echo x > new.txt",
                "git -c filter.f.required=true \
                 -c filter.f.clean='T=$(mktemp) && cat > $T && cat $T && rm $T' add new.txt",
                "git commit -q -m own",
            ],
        );
        sandbox.cannot(
            &fence.profile,
            &[
                r#"cat "$H/.ssh/key""#,
                r#"cat "$H/.config/git/credentials""#,
                r#"cat "$H/Library/Keychains/login.keychain-db""#,
                r#"echo x > "$H/.claude/settings.json""#,
                r#"perl -MIO::Socket::UNIX -e 'IO::Socket::UNIX->new(shift) or die "$!\n"' "$S""#,
                "/usr/bin/open -h",
                "/bin/launchctl version",
                "git update-ref refs/heads/main HEAD",
            ],
        );

        let command = fence.command("git");
        let secret = command.get_envs().find(|(name, _)| *name == "GH_TOKEN");
        assert_eq!(secret, Some((OsStr::new("GH_TOKEN"), None)), "taken away");
    }

    /// The engineer's check, as `run/check.rs` runs it on an untrusted thread: it works in the
    /// worktree and nowhere else, and tells how it ended.
    #[cfg(target_os = "macos")]
    #[test]
    fn under_the_real_sandbox_a_check_works_in_the_worktree_and_tells_its_code() {
        use crate::child::{Groups, ShellEnd, run_shell, shell_args};

        let Some(sandbox) = RealSandbox::new("check") else {
            return;
        };
        let profile = sandbox.profile(false, AgentKind::Other);
        let signalled = std::cell::Cell::new(false);
        let check = |script: &str| {
            let mut command = RealSandbox::clean_of_git(Command::new("/usr/bin/sandbox-exec"));
            command
                .args(["-p", &profile, "/bin/sh"])
                .args(shell_args(script))
                .current_dir(&sandbox.worktree)
                .env("H", &sandbox.home);
            let groups = std::sync::Mutex::<Groups>::default();

            match run_shell(
                &mut command,
                std::time::Duration::from_secs(20),
                1024,
                &groups,
            ) {
                ShellEnd::Ended {
                    code,
                    by_own_signal,
                    said,
                } => {
                    signalled.set(by_own_signal);

                    (code, String::from_utf8(said).unwrap())
                }
                other => panic!("{script}: {other:?}"),
            }
        };

        let passes = "mkdir -p target && echo x > target/built && git status --short && echo fine";
        let (code, said) = check(passes);
        assert_eq!(code, Some(0), "{said}");
        assert!(said.ends_with("fine\n"), "{said}");
        assert_eq!(check("exit 3"), (Some(3), String::new()));

        // Its code is now and then lost to the signal, which is then told: not five times.
        let told = (0..5).any(|_| {
            let (code, _) = check("sleep 60 & trap 'kill 0' EXIT; exit 4");
            assert!(code == Some(4) || signalled.get(), "{code:?}");

            code == Some(4)
        });
        assert!(told);

        let (code, said) = check(r#"echo x > "$H/repo/planted""#);
        assert_eq!(code, Some(1), "{said}");
        assert!(said.contains("Operation not permitted"), "{said}");
        assert!(!sandbox.home.join("repo/planted").exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn under_the_real_sandbox_only_claude_and_antigravity_read_the_keychain_and_none_the_ssh_agent()
    {
        let Some(sandbox) = RealSandbox::new("keys") else {
            return;
        };
        let _listener = std::os::unix::net::UnixListener::bind(&sandbox.socket).unwrap();
        let connect =
            r#"perl -MIO::Socket::UNIX -e 'IO::Socket::UNIX->new(shift) or die "$!\n"' "$S""#;
        let keychain = r#"cat "$H/Library/Keychains/login.keychain-db""#;
        let closed = [
            connect,
            r#"mv "$S" "$S.moved""#,
            r#"mv "${S%/*}" "${S%/*}.moved""#,
            r#"F="${S%/*}"; mv "${F%/*}" "${F%/*}.moved""#,
        ];

        // Without a rule the socket answers.
        sandbox.can("(version 1)(allow default)", &[connect]);

        for agent in [
            AgentKind::Codex,
            AgentKind::Grok,
            AgentKind::OpenCode,
            AgentKind::Other,
        ] {
            let profile = sandbox.profile(false, agent);
            sandbox.cannot(&profile, &closed);
            sandbox.cannot(&profile, &[keychain]);
        }

        // To read, in a run that only reads too, as an issue's planning is, and never to write.
        let write = r#"echo x >> "$H/Library/Keychains/login.keychain-db""#;
        for agent in [AgentKind::Claude, AgentKind::Antigravity] {
            for read_only in [false, true] {
                let profile = sandbox.profile(read_only, agent);
                sandbox.can(&profile, &[keychain]);
                sandbox.cannot(&profile, &closed);
                sandbox.cannot(&profile, &[write]);
            }
        }

        // Named through a link, the socket itself stays as closed.
        let link = sandbox.home.join("agent.sock");
        std::os::unix::fs::symlink(&sandbox.socket, &link).unwrap();
        let host = Host {
            home: Some(&sandbox.home),
            tmpdir: None,
            ssh_socket: Some(&link),
        };
        let linked = build_profile(sandbox.work(false), host, AgentKind::Other).unwrap();
        sandbox.cannot(&linked, &closed);
    }
}
