//! The coding agents Postil knows, and which of them are installed.
//!
//! An agent is a name and the command that starts it as an ACP server (docs/design.md,
//! "Agents"). Postil ships a catalog of agents with a known ACP command ([`BUILT_IN`]); the
//! engineer adds others in the settings (`settings.rs`, `CustomAgent`).
//!
//! An agent is installed when its program is found on the search path. That path is the
//! login shell's `PATH` followed by this process's, then `/opt/homebrew/bin` and
//! `/usr/local/bin`, absolute folders only: an app started from the Dock or Finder
//! gets launchd's short `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`), which leaves out
//! `~/.local/bin`, Homebrew, nvm and the other places agents are installed, so the login
//! shell is asked for the `PATH` a terminal would have.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::{BufRead, BufReader, IsTerminal};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use crate::effort::EffortChoice;
use crate::sync::lock;

/// An agent in the catalog.
#[derive(Debug)]
pub(crate) struct BuiltIn {
    /// The name shown in the settings and stored in `settings.json`.
    pub(crate) name: &'static str,
    /// The program whose presence means the agent is installed.
    pub(crate) program: &'static str,
    /// The command that starts the agent as an ACP server.
    pub(crate) command: &'static str,
}

/// The command that starts the ACP adapter `$package` of npm, at its latest release.
///
/// Postil keeps the adapters current, so the engineer updates only the agent's own program
/// (asked for by the owner on 2026-12-29). `npx` given a bare package name runs a copy
/// installed globally for the `npm` it belongs to, however old, and otherwise the copy it
/// first downloaded, for good: a Mac with claude-agent-acp 0.94.0 installed under nvm offered
/// Opus 5.5 while 0.120.1 offered Opus 5.6. Given `@latest`, it asks the registry at every
/// start which release that is, and replaces its copy when it is another (npm 11.20.0,
/// 2026-12-29).
///
/// The registry is asked twice at most, a second apart, in place of npm's three times over
/// 70 s: when it does not answer, `npx` starts the copy it has. npm hands the two options on
/// to the `npm` an agent starts.
macro_rules! adapter {
    ($package:literal) => {
        concat!(
            "npx -y --fetch-retries=1 --fetch-retry-mintimeout=1000 ",
            $package,
            "@latest",
        )
    };
}

/// The catalog. Each command was checked against the tool's own `--help` on 2026-11-22 where
/// the tool was at hand (Grok `agent stdio`); Claude and Codex speak ACP through the adapters
/// docs/design.md names, and OpenCode through its `acp` command. Antigravity runs through its
/// CLI, `agy`, whose `acp` subcommand answered `initialize` and `session/new` on 2026-11-26
/// (agy 1.5.18); the older `gemini` CLI is not used. The ACP milestone confirms
/// each one end to end. Cursor's CLI has no ACP mode, so it is not listed; a custom agent
/// covers it if it gains one.
pub(crate) const BUILT_IN: [BuiltIn; 5] = [
    BuiltIn {
        name: "Claude",
        program: "claude",
        command: adapter!("@agentclientprotocol/claude-agent-acp"),
    },
    BuiltIn {
        name: "Codex",
        program: "codex",
        command: adapter!("@zed-industries/codex-acp"),
    },
    BuiltIn {
        name: "Antigravity",
        program: "agy",
        command: "agy acp",
    },
    BuiltIn {
        name: "Grok",
        program: "grok",
        command: "grok agent stdio",
    },
    BuiltIn {
        name: "OpenCode",
        program: "opencode",
        command: "opencode acp",
    },
];

/// The arguments `args` of `program`, as an agent's command gives them, with which a run starts
/// it: as they are, but for a run that only reads (`read_only`). Grok runs its web search
/// without asking in every permission mode, and the search's `open_page` action opens any URL,
/// so a Grok run that only reads could send what it read out in a URL (issue #287). There a
/// `grok … agent … stdio` command gets `--disable-web-search`, a flag of `grok` itself that goes
/// before `agent` and drops its `web_search` and `web_fetch` tools, and `--no-leader` after
/// `agent`: a shared leader process keeps the tools it started with, and the flag has no effect
/// there. Both were checked against Grok 1.0.116's `--help` and built-in documentation on
/// 2026-12-20; `agent stdio` refuses the first after `agent`. A command that asks for
/// `--leader` then fails to start, rather than reach the web. Every other command is left as
/// it is.
pub(crate) fn launch_args<'a>(
    program: &str,
    args: impl Iterator<Item = &'a str>,
    read_only: bool,
) -> Vec<&'a str> {
    let mut args: Vec<&str> = args.collect();
    let grok = Path::new(program).file_name() == Some(OsStr::new("grok"));
    let Some(agent) = args.iter().position(|arg| *arg == "agent") else {
        return args;
    };

    if !read_only || !grok || !args[agent..].contains(&"stdio") {
        return args;
    }

    args.insert(agent + 1, "--no-leader");
    args.insert(0, "--disable-web-search");

    args
}

/// The catalog's agent named `name`, exactly as [`BUILT_IN`] spells it.
pub(crate) fn built_in(name: &str) -> Option<&'static BuiltIn> {
    BUILT_IN.iter().find(|agent| agent.name == name)
}

/// The agent a run goes to: its name in the settings, the command that starts it, and the
/// model its session is set to. A follow-up that goes on with a kept agent takes that agent's
/// own choice (`run.rs`, `Runner::follow_up`), so the model it runs stays the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentChoice {
    pub(crate) name: String,
    pub(crate) command: String,
    /// The model id set on the session before its first prompt (`session/set_config_option`);
    /// `None` keeps the agent's own default.
    pub(crate) model: Option<String>,
    /// The effort asked for, set on the session after its model ([`crate::effort`]).
    pub(crate) effort: EffortChoice,
}

/// How long the login shell may take to print its `PATH`. Arbitrary: a slow shell start-up
/// (nvm, conda) takes about a second; longer means it is waiting for something that will not
/// come, and the settings must not hang on it.
const LOGIN_SHELL_TIMEOUT: Duration = Duration::from_secs(5);

/// Result of looking up a program on [`Scanner`]'s cached search path.
#[derive(Debug, Clone)]
pub(crate) enum ProgramLookup {
    Scanning,
    Found(PathBuf),
    Missing,
}

impl From<Option<PathBuf>> for ProgramLookup {
    fn from(found: Option<PathBuf>) -> Self {
        found.map_or(Self::Missing, Self::Found)
    }
}

/// The scan state shared by [`Scanner`] handles.
#[derive(Debug)]
struct ScanState {
    /// The number of the latest scan (0 before the first).
    scan: u64,
    /// The path the latest scan found once it finished, or `None` while it runs.
    path: Option<OsString>,
    /// Where each program looked up was found on the current `path`, cleared on rescan. One not
    /// found is looked for again each time, so that it is there once it is installed.
    programs: HashMap<String, PathBuf>,
}

/// The search path, found on a background thread. Asking the login shell takes about a second
/// (up to [`LOGIN_SHELL_TIMEOUT`] with a slow start-up file), and the page's requests are
/// served by a few workers: [`Scanner::path`] never waits for it, while [`Scanner::wait`],
/// which some routes call, holds its worker until the scan ends.
///
/// The first scan starts when the path is first asked for, so a launch that never opens the
/// settings never runs the engineer's start-up files; another starts on every
/// [`Scanner::rescan`]. While the latest scan runs, [`Scanner::path`] is `None` and the page
/// asks again shortly. An older scan that finishes after a newer one started is dropped, so
/// a rescan always shows its own result.
#[derive(Clone)]
pub(crate) struct Scanner {
    find: Arc<dyn Fn() -> OsString + Send + Sync>,
    /// The latest scan state. Locked only to read or replace; never held while a scan runs.
    /// A poisoned lock is taken as it is: the state is replaced whole, so a panic in a scan
    /// cannot leave it half-written.
    state: Arc<Mutex<ScanState>>,
    /// Signalled whenever a scan stores its path, for [`Scanner::wait`].
    found: Arc<Condvar>,
}

impl Scanner {
    /// A scanner whose scans call `find` (in the app, [`search_path`]). No scan runs yet.
    pub(crate) fn new(find: impl Fn() -> OsString + Send + Sync + 'static) -> Self {
        Self {
            find: Arc::new(find),
            state: Arc::new(Mutex::new(ScanState {
                scan: 0,
                path: None,
                programs: HashMap::new(),
            })),
            found: Arc::new(Condvar::new()),
        }
    }

    /// Starts a new scan; the result of any scan still running is dropped.
    pub(crate) fn rescan(&self) {
        self.start(&mut lock(&self.state));
    }

    /// The scan state, locked, with the first scan started when none ran.
    fn started(&self) -> MutexGuard<'_, ScanState> {
        let mut state = lock(&self.state);
        if state.scan == 0 {
            self.start(&mut state);
        }

        state
    }

    /// The latest scan's search path, or `None` while it runs. The first call starts the
    /// first scan.
    pub(crate) fn path(&self) -> Option<OsString> {
        self.started().path.clone()
    }

    /// Resolves `program` on the latest scan's search path, caching what is found per scan.
    pub(crate) fn find_program(&self, program: &str) -> ProgramLookup {
        let (scan, search_path) = {
            let state = self.started();
            let Some(path) = &state.path else {
                return ProgramLookup::Scanning;
            };

            if let Some(cached) = state.programs.get(program) {
                return ProgramLookup::Found(cached.clone());
            }

            (state.scan, path.clone())
        };

        let found = find_program(program, &search_path);
        let mut state = lock(&self.state);
        if state.scan == scan
            && let Some(found) = &found
        {
            state.programs.insert(program.to_owned(), found.clone());
        }

        found.into()
    }

    /// The latest scan's search path, waiting for the scan to finish. Starts the first scan
    /// when none ran. A rescan started while this waits is waited for too.
    pub(crate) fn wait(&self) -> OsString {
        let mut state = self.started();
        loop {
            if let Some(path) = &state.path {
                return path.clone();
            }
            state = self
                .found
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Starts a scan, with the state already locked so two first calls start one scan. The
    /// scan's thread takes the lock only after `find` returns.
    fn start(&self, state: &mut ScanState) {
        state.scan += 1;
        state.path = None;
        state.programs.clear();

        let scan = state.scan;
        let find = Arc::clone(&self.find);
        let shared = Arc::clone(&self.state);
        let found = Arc::clone(&self.found);
        let finish = move || {
            // A `find` that panics leaves an empty path, so that no `Scanner::wait` waits for
            // ever on a scan that ended.
            let path = catch_unwind(AssertUnwindSafe(|| find())).unwrap_or_default();
            let mut state = lock(&shared);
            if state.scan == scan {
                state.path = Some(path);
                found.notify_all();
            }
        };
        let spawned = std::thread::Builder::new()
            .name("agent-scan".to_owned())
            .spawn(finish);
        if spawned.is_err() {
            // Fails only when the process is out of threads or memory. The settings then list
            // every agent as not found rather than wait for a scan that never runs. A `wait`
            // blocked on an earlier scan, which this one replaced, is woken to read it.
            state.path = Some(OsString::new());
            self.found.notify_all();
        }
    }
}

impl fmt::Debug for Scanner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scanner")
            .field("state", &*lock(&self.state))
            .finish_non_exhaustive()
    }
}

/// The directories to look for agents in: the login shell's `PATH`, then this process's.
/// Either part is left out when it is unknown.
///
/// Started from a terminal (standard input is one), this process's `PATH` already is the
/// login shell's, so the shell is not asked: an interactive shell started under a terminal
/// can take the terminal over, and the engineer's prompt would stop answering.
pub(crate) fn search_path() -> OsString {
    let from_terminal = std::io::stdin().is_terminal();
    let shell = std::env::var_os("SHELL")
        .filter(|_| !from_terminal)
        .map(PathBuf::from);
    let login = shell.and_then(|shell| login_shell_path(&shell, LOGIN_SHELL_TIMEOUT));
    let own = std::env::var_os("PATH");

    // Standard Homebrew/user directories as a lowest-priority fallback when launched from
    // Finder/Dock if the login shell timed out or failed to print PATH.
    let fallback = Some(OsString::from("/opt/homebrew/bin:/usr/local/bin"));
    let parts = [login, own, fallback];

    joined_absolute(parts.iter().flatten())
}

/// The folders of `paths`, each once and in order, leaving out every entry that is not an
/// absolute path. An empty entry (a `PATH` ending in `:`) or a relative one (`./bin`,
/// `node_modules/.bin`) means the current folder, which for an agent is the worktree: a program
/// committed to the repository would run in place of `node` or `git`.
fn joined_absolute<'a>(paths: impl Iterator<Item = &'a OsString>) -> OsString {
    let mut seen = HashSet::new();
    std::env::join_paths(
        paths
            .flat_map(std::env::split_paths)
            .filter(|dir| dir.is_absolute() && seen.insert(dir.clone())),
    )
    .expect("split_paths never yields a part holding `:`, the one thing join_paths refuses")
}

/// The markers around the `PATH` in the login shell's output.
const START: &str = "__POSTIL_PATH_START__";
const END: &str = "__POSTIL_PATH_END__";

/// The `PATH` that `shell` sets up for an interactive login, or `None` when the shell cannot
/// be started, prints nothing usable, or does not print it within `timeout`.
///
/// The shell runs `-i -l -c` so both its login and its interactive start-up files run: nvm
/// and most installers add themselves to `.zshrc` or `.bashrc`, which only interactive shells
/// read. Those files may print, so the value is read between two marker lines. The command
/// uses only `echo`, `;` and an absolute `printenv`, which sh, bash, zsh and fish all accept.
///
/// The shell runs in its own process group, so even with a terminal at hand it cannot make
/// itself the terminal's foreground job. Its output is read on a thread of its own while it
/// runs, so output larger than the pipe holds does not block it, and the reading stops at the
/// end marker: a background job that a start-up file left holding the pipe cannot keep it
/// waiting. The timeout covers starting, printing and reading; after it, or after the
/// `PATH` arrived, the shell's process group is killed ([`crate::child::end`]), which closes the
/// pipe, and so ends a reader still waiting on it, unless a process outside the group holds
/// it too.
fn login_shell_path(shell: &Path, timeout: Duration) -> Option<OsString> {
    let mut child = Command::new(shell)
        .process_group(0)
        .args(["-i", "-l", "-c"])
        // Leading `echo;` ensures `START` begins on its own line even when an interactive shell
        // startup script writes OSC sequences or status text without a trailing newline.
        .arg(format!(
            "echo; echo {START}; /usr/bin/printenv PATH; echo {END}"
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let path = child.stdout.take().and_then(|stdout| {
        let (sender, receiver) = mpsc::sync_channel(1);
        let read = move || {
            // The receiver is gone once the timeout passed; nobody wants the value then.
            drop(sender.send(marked_path(BufReader::new(stdout))));
        };
        let reader = std::thread::Builder::new()
            .name("login-shell-path".to_owned())
            .spawn(read);
        reader.ok()?;

        receiver.recv_timeout(timeout).ok().flatten()
    });

    drop(crate::child::end(&mut child));

    path
}

/// The line between the [`START`] and [`END`] lines of `out`, read only as far as `END`.
/// Read as bytes: a start-up file's banner that is not UTF-8 (a Latin-1 `fortune`, an 8-bit
/// escape) must not end the read before the markers, nor a folder's name the path.
fn marked_path(out: impl BufRead) -> Option<OsString> {
    use std::os::unix::ffi::OsStringExt as _;

    let mut lines = out.split(b'\n').map_while(Result::ok).map(|mut line| {
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        line
    });
    lines.find(|line| line == START.as_bytes())?;

    let path = lines.next()?;
    let path = path.trim_ascii();

    (lines.next()? == END.as_bytes() && !path.is_empty()).then(|| OsString::from_vec(path.to_vec()))
}

/// Where `program` is: itself when it is a path (it contains a `/`), else the first
/// executable file of that name in `search_path`. `None` when there is none.
pub(crate) fn find_program(program: &str, search_path: &OsStr) -> Option<PathBuf> {
    if program.contains('/') {
        let path = PathBuf::from(program);
        return is_executable(&path).then_some(path);
    }
    std::env::split_paths(search_path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(program))
        .find(|path| is_executable(path))
}

/// Whether `path` is an executable file.
pub(crate) fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Whether `choice` can start from `search_path`: the program its command starts is there,
/// and for a built-in agent its own program too (Claude's command starts `npx`, which runs
/// nothing without `claude`). Looks at the disk; starts nothing.
pub(crate) fn is_installed(choice: &AgentChoice, search_path: &OsStr) -> bool {
    let Some(starts) = program_of(&choice.command) else {
        return false;
    };
    let own = built_in(&choice.name).map(|agent| agent.program);
    own.into_iter()
        .chain([starts])
        .all(|program| find_program(program, search_path).is_some())
}

/// The program a command starts: its first word. Commands are split on whitespace, without
/// quoting (`settings.rs` refuses quotes), so a program path with a space cannot be named.
pub(crate) fn program_of(command: &str) -> Option<&str> {
    command.split_whitespace().next()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Instant;

    use super::*;
    use crate::testing::TempDir;

    /// Writes `text` to the file `name` in `dir`, with permissions `mode`.
    fn file(dir: &TempDir, name: &str, text: &str, mode: u32) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();

        path
    }

    /// A Grok run that only reads starts with no web search, in a process of its own; every
    /// other command, and Grok's in a run that may write, is left as it is (issue #287).
    #[test]
    fn a_read_only_grok_starts_without_web_search_and_no_leader() {
        let launched = |command: &str, read_only| {
            let mut words = command.split_whitespace();
            let program = words.next().unwrap();
            let args = launch_args(program, words, read_only);

            std::iter::once(program)
                .chain(args)
                .collect::<Vec<_>>()
                .join(" ")
        };
        let read_only = |command: &str| launched(command, true);
        assert_eq!(
            read_only("grok agent stdio"),
            "grok --disable-web-search agent --no-leader stdio"
        );
        assert_eq!(
            read_only("/Users/me/.grok/bin/grok --model grok-4.6 agent --always-approve stdio"),
            "/Users/me/.grok/bin/grok --disable-web-search --model grok-4.6 agent --no-leader \
             --always-approve stdio"
        );

        // A leader asked for is kept, and Grok refuses the pair: it does not start.
        assert_eq!(
            read_only("grok agent --leader stdio"),
            "grok --disable-web-search agent --no-leader --leader stdio"
        );
        for command in [
            "grok agent serve",
            "grok models",
            "grokker agent stdio",
            "/Users/me/grok/bin/agy acp",
            "/Users/me/grok/node agent stdio",
            "env grok agent stdio",
            "agy acp",
            "npx -y @agentclientprotocol/claude-agent-acp@latest",
            "node tests/fake-agent.mjs agent stdio",
        ] {
            assert_eq!(read_only(command), command);
        }

        assert_eq!(launched("grok agent stdio", false), "grok agent stdio");
    }

    #[test]
    fn an_agent_s_path_keeps_absolute_folders_once_and_in_order() {
        let paths = [
            OsString::from("/b:/a::./bin:node_modules/.bin"),
            OsString::from("/a:/c:"),
        ];
        assert_eq!(joined_absolute(paths.iter()), OsString::from("/b:/a:/c"));
        assert_eq!(
            joined_absolute([OsString::from(":")].iter()),
            OsString::new()
        );
    }

    #[test]
    fn a_program_is_found_only_as_an_executable_file_in_an_absolute_directory() {
        let first = TempDir::new("agents-first");
        let second = TempDir::new("agents-second");

        file(&first, "agent", "", 0o644);

        let wanted = file(&second, "agent", "", 0o755);

        fs::create_dir(first.path().join("tool")).unwrap();

        let path =
            std::env::join_paths(["relative/dir".as_ref(), first.path(), second.path()]).unwrap();

        assert_eq!(
            find_program("agent", &path),
            Some(wanted.clone()),
            "the first match is not executable, so the second is the one"
        );
        assert_eq!(
            find_program("tool", &path),
            None,
            "a directory is not a program"
        );
        assert_eq!(find_program("missing", &path), None);
        assert_eq!(
            find_program(wanted.to_str().unwrap(), OsStr::new("")),
            Some(wanted.clone()),
            "a path is taken as it is, whatever the search path"
        );
    }

    #[test]
    fn a_built_in_agent_is_installed_only_with_its_own_program_beside_the_one_it_starts() {
        let dir = TempDir::new("agents-installed");
        file(&dir, "npx", "", 0o755);
        file(&dir, "codex", "", 0o755);

        let path = std::env::join_paths([dir.path()]).unwrap();
        let choice = |name: &str, command: &str| AgentChoice {
            name: name.to_owned(),
            command: command.to_owned(),
            model: None,
            effort: EffortChoice::default(),
        };

        let command = |name: &str| built_in(name).unwrap().command;

        // Both start through npx: Claude's own program is missing, Codex's is there.
        assert!(!is_installed(&choice("Claude", command("Claude")), &path));
        assert!(is_installed(&choice("Codex", command("Codex")), &path));

        // Each adapter is asked for at its latest release (`adapter!`).
        for agent in BUILT_IN
            .iter()
            .filter(|agent| agent.command.starts_with("npx "))
        {
            assert!(agent.command.ends_with("-acp@latest"), "{}", agent.command);
        }

        // A custom agent needs only the program its command starts.
        assert!(is_installed(&choice("Mine", "npx mine"), &path));
        assert!(!is_installed(&choice("Mine", "mine --acp"), &path));
        assert!(!is_installed(&choice("Mine", "  "), &path));
    }

    #[test]
    fn the_login_shell_path_is_read_between_the_markers_whatever_its_start_up_prints() {
        let dir = TempDir::new("agents-shell");
        // Stands in for zsh: prints like a noisy .zshrc, then runs the command it was given
        // (`-i -l -c COMMAND`, so the command is the fourth argument) with a known PATH.
        let shell = file(
            &dir,
            "fake-shell",
            concat!(
                "#!/bin/sh\n",
                "echo 'welcome back'\n",
                "PATH=/opt/agents/bin:/usr/bin exec /bin/sh -c \"$4\"\n",
            ),
            0o755,
        );
        assert_eq!(
            login_shell_path(&shell, LOGIN_SHELL_TIMEOUT),
            Some(OsString::from("/opt/agents/bin:/usr/bin"))
        );
    }

    #[test]
    fn start_up_output_larger_than_the_pipe_does_not_block_the_shell() {
        let dir = TempDir::new("agents-loud-shell");
        // 200 kB of noise: three times what the pipe holds on macOS.
        let shell = file(
            &dir,
            "loud",
            concat!(
                "#!/bin/sh\n",
                "head -c 200000 /dev/zero | tr '\\0' x\n",
                "echo\n",
                "PATH=/opt/loud/bin exec /bin/sh -c \"$4\"\n",
            ),
            0o755,
        );
        assert_eq!(
            login_shell_path(&shell, LOGIN_SHELL_TIMEOUT),
            Some(OsString::from("/opt/loud/bin"))
        );
    }

    #[test]
    fn a_background_job_holding_the_output_open_does_not_hold_up_the_path() {
        let dir = TempDir::new("agents-daemon-shell");
        // Like a .zshrc that starts a daemon without redirecting its output: the job keeps
        // the pipe open for 30 s after the shell exits.
        let shell = file(
            &dir,
            "daemon",
            concat!(
                "#!/bin/sh\n",
                "sleep 30 &\n",
                "PATH=/opt/daemon/bin exec /bin/sh -c \"$4\"\n",
            ),
            0o755,
        );
        // Reading to the end of the output would wait the 30 s and time out with no path.
        assert_eq!(
            login_shell_path(&shell, LOGIN_SHELL_TIMEOUT),
            Some(OsString::from("/opt/daemon/bin"))
        );
    }

    #[test]
    fn only_a_non_empty_line_between_both_markers_is_a_path() {
        let read = |text: &str| marked_path(text.as_bytes());
        let marked = |middle: &str| format!("noise\n{START}\n{middle}\n{END}\n");
        assert_eq!(read(&marked(" /a:/b ")), Some(OsString::from("/a:/b")));
        assert_eq!(read(&marked("  ")), None, "an empty PATH is no PATH");
        assert_eq!(
            read(&format!("{START}\n/a\n")),
            None,
            "cut off before the end"
        );
        assert_eq!(read(&format!("{START}\n/a\nnot the end\n")), None);
        assert_eq!(read("/a\n"), None, "no markers");

        // A banner that is not UTF-8 before the markers, a folder whose name is not, and a
        // line ending in CRLF.
        let bytes = [
            b"caf\xe9 du jour\n".as_slice(),
            START.as_bytes(),
            b"\r\n/a:/opt/b\xffin\n",
            END.as_bytes(),
            b"\n",
        ]
        .concat();
        let path = marked_path(bytes.as_slice()).unwrap();
        assert_eq!(
            std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()),
            b"/a:/opt/b\xffin"
        );
    }

    #[test]
    fn a_login_shell_that_fails_hangs_or_is_missing_gives_no_path() {
        let dir = TempDir::new("agents-bad-shell");
        let failing = file(&dir, "failing", "#!/bin/sh\nexit 3\n", 0o755);
        let silent = file(&dir, "silent", "#!/bin/sh\necho no markers here\n", 0o755);

        // Like a start-up file whose command hangs: the shell waits on a child that the
        // timeout must not leave running. The child's pid goes to a file for the check below.
        let pid_file = dir.path().join("hung.pid");
        let script = format!(
            "#!/bin/sh\nsleep 30 &\necho $! > {}\nwait\n",
            pid_file.display()
        );
        let hanging = file(&dir, "hanging", &script, 0o755);

        assert_eq!(login_shell_path(&failing, LOGIN_SHELL_TIMEOUT), None);
        assert_eq!(login_shell_path(&silent, LOGIN_SHELL_TIMEOUT), None);
        assert_eq!(
            login_shell_path(&dir.path().join("absent"), LOGIN_SHELL_TIMEOUT),
            None
        );

        let started = Instant::now();

        assert_eq!(login_shell_path(&hanging, Duration::from_secs(2)), None);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "a hanging shell is killed at the timeout, not waited for"
        );

        let pid = fs::read_to_string(&pid_file).unwrap();
        let alive = || {
            Command::new("/bin/kill")
                .args(["-0", pid.trim()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        };

        // Killed with the group; launchd reaps it a moment later.
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive() {
            assert!(Instant::now() < deadline, "the hung command still runs");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn an_agent_installed_while_postil_runs_is_found_with_no_rescan() {
        let dir = TempDir::new("agents-late");
        let path = dir.path().as_os_str().to_owned();
        let scanner = Scanner::new(move || path.clone());
        scanner.wait();

        assert!(matches!(
            scanner.find_program("late"),
            ProgramLookup::Missing
        ));
        let late = file(&dir, "late", "", 0o755);
        assert!(matches!(
            scanner.find_program("late"),
            ProgramLookup::Found(found) if found == late
        ));
    }

    #[test]
    fn a_rescan_shows_its_own_result_even_when_an_older_scan_finishes_later() {
        // The first scan to run takes the gate, says so on `entered`, waits for `release`,
        // and finds "old"; any later scan finds "new" at once. The rescan starts only after
        // the first scan took the gate, so the held scan is the older one.
        let (release, gate) = mpsc::channel::<()>();
        let (entered, first_running) = mpsc::channel::<()>();
        let gate = Mutex::new(Some((gate, entered)));
        let scanner = Scanner::new(move || {
            // Taken in its own statement: a guard in the `match` would be held while the
            // first scan waits, and the second scan would wait for the lock.
            let first = lock(&gate).take();
            match first {
                Some((gate, entered)) => {
                    entered.send(()).unwrap();
                    gate.recv().expect("the test releases the first scan");
                    OsString::from("old")
                }
                None => OsString::from("new"),
            }
        });
        assert_eq!(scanner.path(), None, "asking starts the first scan");
        first_running.recv().unwrap();
        assert_eq!(
            scanner.path(),
            None,
            "the first scan is held, so it is still running"
        );

        std::thread::scope(|scope| {
            // Whether it starts waiting before the rescan or after, a waiter gets the newest
            // scan's path: the older scan is held until the end of this scope.
            let waiting = scope.spawn(|| scanner.wait());
            scanner.rescan();
            assert_eq!(waiting.join().unwrap(), "new");
        });
        release.send(()).unwrap();

        // Each scan thread holds a clone of the state until it ends, after its store.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&scanner.state) > 1 {
            assert!(Instant::now() < deadline, "the first scan did not end");
            std::thread::yield_now();
        }

        assert_eq!(
            scanner.path(),
            Some(OsString::from("new")),
            "the older scan's result was dropped"
        );
    }

    #[test]
    fn the_built_in_names_are_unique_whatever_the_case() {
        // Settings name agents by these names (`enabledAgents`, the `agent` and `reviewers`
        // slots), and custom names are refused when they match one regardless of case.
        for (index, agent) in BUILT_IN.iter().enumerate() {
            for other in &BUILT_IN[index + 1..] {
                assert!(
                    !agent.name.eq_ignore_ascii_case(other.name),
                    "{}",
                    agent.name
                );
            }
        }
    }
}
