//! The ACP adapters from npm, which Postil installs and keeps current (docs/design.md,
//! "Agents").
//!
//! Claude and Codex speak ACP through an adapter, a package of npm that brings its own copy of
//! the agent. The catalog's command for each is `npx -y <package>`, and `npx` never updates
//! what that runs: a copy installed globally for the `npm` it belongs to, however old, wins
//! over the registry's. A Mac with claude-agent-acp 0.94.0 installed under nvm offered Opus 5.5
//! on 2026-12-29, when 0.120.1 offered Opus 5.6, and emptying npm's cache changed nothing. The
//! engineer updates the agent's own program and nothing else (asked for by the owner that day),
//! so Postil holds a copy of its own:
//!
//! ```text
//! ~/.postil/adapters/lock
//! ~/.postil/adapters/<bin>/current                          the version agents start
//! ~/.postil/adapters/<bin>/<version>/node_modules/.bin/<bin>
//! ```
//!
//! [`keep_current`] asks the registry for the latest release and installs one it does not
//! have; [`installed`] gives the program an agent's command starts from then on, in place of
//! `npx`. Until a first install is done, and wherever `npm` is missing, the command runs as it
//! is written.
//!
//! # Invariants
//!
//! - No agent's start asks the registry. `npx <package>@latest` would, from the worktree the
//!   agent starts in, whose `.npmrc` names the registry: a repository could then say where the
//!   adapter's code comes from at every start. Both of [`keep_current`]'s `npm` commands take
//!   their project from `--prefix`, a folder of Postil's, so no repository's `.npmrc` is read
//!   (npm 11.20.0, 2026-12-29: an install so started from a folder whose `.npmrc` names a dead
//!   registry went to npm's own).
//! - `current` names a version only once its install succeeded and left the program, and is
//!   replaced whole. A folder an install left half-made is never started, and is removed by the
//!   next install of that version.
//! - Every change is made under `lock`, so two windows do not install into one folder.
//! - A version's folder is removed only [`KEEP_OLD`] after its install: an agent started
//!   from it goes on starting programs out of it.
//! - A version is a name of one folder: [`is_version`] refuses what holds a `/` or starts
//!   with a `.`, whoever wrote it.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use crate::agents;
use crate::child::{self, Keep, Limits, Outcome};
use crate::files;

/// An adapter Postil keeps.
#[derive(Debug)]
pub(crate) struct Adapter {
    /// The catalog's name of the agent it is for ([`agents::BUILT_IN`]).
    pub(crate) agent: &'static str,
    /// Its package in npm's registry.
    package: &'static str,
    /// The program the package installs (its `bin`), which is also its folder's name. Read from
    /// the registry on 2026-12-29: claude-agent-acp 0.120.1, codex-acp 0.16.0.
    bin: &'static str,
}

/// The adapters kept: those of the catalog's commands that start `npx`.
pub(crate) const ADAPTERS: [Adapter; 2] = [
    Adapter {
        agent: "Claude",
        package: "@agentclientprotocol/claude-agent-acp",
        bin: "claude-agent-acp",
    },
    Adapter {
        agent: "Codex",
        package: "@zed-industries/codex-acp",
        bin: "codex-acp",
    },
];

/// How long `npm view` may take. Arbitrary: it is one request, answered in under a second.
const VIEW_TIMEOUT: Duration = Duration::from_mins(1);

/// How long `npm install` may take. Arbitrary: Claude's adapter brings a program of some
/// 200 MB, minutes on a slow link.
const INSTALL_TIMEOUT: Duration = Duration::from_mins(15);

/// How long after its install a version that is no longer the current one is kept. Arbitrary:
/// longer than an agent stays open, short enough that a release every few days leaves two or
/// three copies.
const KEEP_OLD: Duration = Duration::from_hours(7 * 24);

/// What is kept of what `npm` prints: a version, or the end of its errors.
const MAX_OUTPUT: usize = 4096;

/// The longest version taken. Arbitrary: npm's are some ten characters.
const MAX_VERSION: usize = 64;

impl Adapter {
    /// The adapter `command` starts through `npx`: `npx -y <package>`, as the catalog writes
    /// it, and nothing more. A command with other words is the engineer's own, and runs as it
    /// is written.
    fn of_command(command: &str) -> Option<&'static Self> {
        let mut words = command.split_whitespace();
        let (npx, yes, package) = (words.next()?, words.next()?, words.next()?);
        if npx != "npx" || yes != "-y" || words.next().is_some() {
            return None;
        }

        ADAPTERS.iter().find(|adapter| adapter.package == package)
    }

    /// The folder of its versions under `root`.
    fn folder(&self, root: &Path) -> PathBuf {
        root.join(self.bin)
    }

    /// Its program, as an install of `version` leaves it.
    fn program(&self, root: &Path, version: &str) -> PathBuf {
        self.folder(root)
            .join(version)
            .join("node_modules/.bin")
            .join(self.bin)
    }

    /// The version `current` names, when it names one.
    fn current(&self, root: &Path) -> Option<String> {
        let text = fs::read_to_string(self.folder(root).join("current")).ok()?;
        let version = text.trim();

        is_version(version).then(|| version.to_owned())
    }
}

/// Whether `text` is a version as npm writes one (`0.120.1`, `1.0.0-beta.2`), which makes it
/// the name of one folder: it starts with a digit and holds no `/`.
fn is_version(text: &str) -> bool {
    let known = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+');

    text.len() <= MAX_VERSION
        && text.starts_with(|c: char| c.is_ascii_digit())
        && text.chars().all(known)
}

/// Where the adapters are kept: `~/.postil/adapters`. `None` without a home folder, and in
/// the tests, whose agents are never the machine's.
pub(crate) fn root() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }

    let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;

    Some(PathBuf::from(home).join(".postil/adapters"))
}

/// The program that `command` starts in place of `npx`: the copy under `root` of the adapter
/// it names, at its current version. `None` for any other command, and until an install is
/// done.
pub(crate) fn installed(command: &str, root: &Path) -> Option<PathBuf> {
    let adapter = Adapter::of_command(command)?;
    let program = adapter.program(root, &adapter.current(root)?);

    agents::is_executable(&program).then_some(program)
}

/// Installs `adapter`'s latest release under `root`, unless it is the current one, with the
/// `npm` on `search_path`. Says whether another version is current now. Takes as long as the
/// download does.
///
/// # Errors
///
/// Why it could not: no `npm`, another window at it, a registry that did not answer, an
/// install that failed. The current version stays as it was.
pub(crate) fn keep_current(
    adapter: &Adapter,
    root: &Path,
    search_path: &OsStr,
) -> Result<bool, String> {
    let npm = agents::find_program("npm", search_path).ok_or("npm is not installed")?;
    let npm = |args: &[&OsStr], timeout| run_npm(&npm, root, search_path, args, timeout);
    let folder = adapter.folder(root);
    fs::create_dir_all(&folder)
        .map_err(|error| format!("cannot make {}: {error}", folder.display()))?;
    let _lock = files::lock(&root.join("lock"))
        .map_err(|error| format!("the adapters are locked: {error}"))?;

    let view: [&OsStr; 5] = [
        "view".as_ref(),
        "--prefix".as_ref(),
        root.as_ref(),
        adapter.package.as_ref(),
        "version".as_ref(),
    ];
    let said = npm(&view, VIEW_TIMEOUT)?;
    let latest = said.trim();
    if !is_version(latest) {
        return Err(format!("npm named no version: {latest:?}"));
    }

    let program = adapter.program(root, latest);
    if adapter.current(root).as_deref() == Some(latest) && agents::is_executable(&program) {
        remove_old(&folder, latest);

        return Ok(false);
    }

    // What an install that did not finish left.
    let into = folder.join(latest);
    remove_folder(&into).map_err(|error| format!("cannot clear {}: {error}", into.display()))?;

    let package = format!("{}@{latest}", adapter.package);
    let install: [&OsStr; 7] = [
        "install".as_ref(),
        "--prefix".as_ref(),
        into.as_ref(),
        // Neither adapter has a script to run (checked 2026-12-29), and one added later would
        // run unasked, as this user.
        "--ignore-scripts".as_ref(),
        "--no-audit".as_ref(),
        "--no-fund".as_ref(),
        package.as_ref(),
    ];
    let installed = npm(&install, INSTALL_TIMEOUT).and_then(|_| {
        if agents::is_executable(&program) {
            Ok(())
        } else {
            Err(format!("{package} installed no {}", adapter.bin))
        }
    });
    if let Err(error) = installed {
        drop(remove_folder(&into));

        return Err(error);
    }

    files::write_atomically(&folder.join("current"), latest.as_bytes())
        .map_err(|error| format!("cannot name {latest} the current version: {error}"))?;
    remove_old(&folder, latest);

    Ok(true)
}

/// Runs `npm` with `args` in `root`, and gives what it printed.
fn run_npm(
    npm: &Path,
    root: &Path,
    search_path: &OsStr,
    args: &[&OsStr],
    timeout: Duration,
) -> Result<String, String> {
    let mut command = Command::new(npm);
    command
        .args(args)
        .current_dir(root)
        // `npm` starts `node` by name.
        .env("PATH", search_path);
    let limits = Limits {
        timeout,
        stdout: Keep::Head(MAX_OUTPUT),
        stderr: Some(Keep::Tail(MAX_OUTPUT)),
        end_group: true,
    };

    match child::run(&mut command, None, &limits, None) {
        Outcome::NotStarted(error) => Err(format!("npm did not start: {error}")),
        Outcome::TimedOut => Err(format!("npm was not done in {} s", timeout.as_secs())),
        Outcome::Exited(exit) if exit.status.is_some_and(|status| status.success()) => {
            Ok(String::from_utf8_lossy(&exit.stdout).into_owned())
        }
        Outcome::Exited(exit) => Err(format!(
            "npm failed: {}",
            String::from_utf8_lossy(&exit.stderr).trim()
        )),
    }
}

/// Removes `folder` and what it holds; one that is not there is removed already.
fn remove_folder(folder: &Path) -> io::Result<()> {
    match fs::remove_dir_all(folder) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Removes the versions in `folder` installed more than [`KEEP_OLD`] ago, but for `current`.
/// One that cannot be read or removed stays: the next install tries again.
fn remove_old(folder: &Path, current: &str) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    let old = |path: &Path| {
        let installed = path.metadata().and_then(|meta| meta.modified());

        installed.is_ok_and(|at| {
            SystemTime::now()
                .duration_since(at)
                .is_ok_and(|age| age > KEEP_OLD)
        })
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && entry.file_name() != current && old(&path) {
            drop(fs::remove_dir_all(&path));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::testing::TempDir;

    const CLAUDE: &Adapter = &ADAPTERS[0];
    const COMMAND: &str = "npx -y @agentclientprotocol/claude-agent-acp";

    /// A folder with an `npm` that names `version` the latest and installs any version by
    /// making its program, or fails to when `installs` is false. It notes each call in
    /// `calls`, with the folder it ran in.
    fn fake_npm(dir: &Path, version: &str, installs: bool) -> OsString {
        let bin = dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let calls = dir.join("calls");
        let install = if installs {
            r#"mkdir -p "$3/node_modules/.bin" && : > "$3/node_modules/.bin/claude-agent-acp" \
                && chmod +x "$3/node_modules/.bin/claude-agent-acp""#
        } else {
            r#"mkdir -p "$3/node_modules"; echo "no such release" >&2; exit 1"#
        };
        let script = format!(
            "#!/bin/sh\necho \"$PWD: $*\" >> '{}'\ncase \"$1\" in\n  view) echo '{version}' ;;\n  \
             install) {install} ;;\nesac\n",
            calls.display()
        );
        let npm = bin.join("npm");
        fs::write(&npm, script).unwrap();
        fs::set_permissions(&npm, fs::Permissions::from_mode(0o755)).unwrap();

        std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")]).unwrap()
    }

    fn calls(dir: &Path) -> Vec<String> {
        fs::read_to_string(dir.join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn only_the_catalogs_own_command_is_an_adapters() {
        assert!(Adapter::of_command(COMMAND).is_some());
        assert_eq!(
            Adapter::of_command("npx  -y   @zed-industries/codex-acp").map(|adapter| adapter.agent),
            Some("Codex")
        );
        for command in [
            "",
            "npx",
            "npx -y",
            "npx -y @agentclientprotocol/claude-agent-acp --beta",
            "npx -y @agentclientprotocol/claude-agent-acp@0.94.0",
            "npx @agentclientprotocol/claude-agent-acp",
            "bunx -y @agentclientprotocol/claude-agent-acp",
            "npx -y opencode-ai",
            "claude-agent-acp",
        ] {
            assert!(Adapter::of_command(command).is_none(), "{command}");
        }

        // Each is the command of the agent it names.
        for adapter in &ADAPTERS {
            let command = agents::built_in(adapter.agent).unwrap().command;
            let found = Adapter::of_command(command).unwrap();
            assert_eq!(found.package, adapter.package, "{command}");
        }
    }

    #[test]
    fn a_version_names_one_folder() {
        for version in ["0.120.1", "1.0.0-beta.2", "2.0.0+build.5", "10.0.0"] {
            assert!(is_version(version), "{version}");
        }
        let long = "1".repeat(MAX_VERSION + 1);
        for text in [
            "", ".", "..", "../0.1.0", "0.1/..", "v1.0.0", "latest", "1.0 0", &long,
        ] {
            assert!(!is_version(text), "{text}");
        }
    }

    #[test]
    fn the_latest_release_is_installed_once_and_started_from_then_on() {
        let dir = TempDir::new("adapters-installed");
        let root = dir.path().join("adapters");
        let path = fake_npm(dir.path(), "0.120.1", true);
        assert_eq!(installed(COMMAND, &root), None);

        assert_eq!(keep_current(CLAUDE, &root, &path), Ok(true));
        let program = root.join("claude-agent-acp/0.120.1/node_modules/.bin/claude-agent-acp");
        assert_eq!(installed(COMMAND, &root), Some(program));
        assert_eq!(installed("npx -y @zed-industries/codex-acp", &root), None);
        assert_eq!(installed(&format!("{COMMAND} --beta"), &root), None);

        // Both commands ran in Postil's folder and took their project from `--prefix`, so no
        // repository's `.npmrc` was read.
        let shown = |path: &Path| path.canonicalize().unwrap().display().to_string();
        let at = shown(&root);
        let prefix = root.display();
        let package = "@agentclientprotocol/claude-agent-acp";
        assert_eq!(
            calls(dir.path()),
            [
                format!("{at}: view --prefix {prefix} {package} version"),
                format!(
                    "{at}: install --prefix {prefix}/claude-agent-acp/0.120.1 --ignore-scripts \
                     --no-audit --no-fund {package}@0.120.1"
                ),
            ]
        );

        // The same release again: asked about, not installed.
        assert_eq!(keep_current(CLAUDE, &root, &path), Ok(false));
        assert_eq!(calls(dir.path()).len(), 3);

        // A newer one is installed beside it, and the older stays for the agents it started.
        let path = fake_npm(dir.path(), "0.121.0", true);
        assert_eq!(keep_current(CLAUDE, &root, &path), Ok(true));
        let newer = root.join("claude-agent-acp/0.121.0/node_modules/.bin/claude-agent-acp");
        assert_eq!(installed(COMMAND, &root), Some(newer));
        assert!(root.join("claude-agent-acp/0.120.1").is_dir());
    }

    #[test]
    fn a_failed_install_leaves_the_current_version_and_no_folder() {
        let dir = TempDir::new("adapters-failed");
        let root = dir.path().join("adapters");
        assert_eq!(
            keep_current(CLAUDE, &root, &fake_npm(dir.path(), "0.120.1", true)),
            Ok(true)
        );
        let current = installed(COMMAND, &root);

        let failing = fake_npm(dir.path(), "0.121.0", false);
        let error = keep_current(CLAUDE, &root, &failing).unwrap_err();
        assert_eq!(error, "npm failed: no such release");
        assert_eq!(installed(COMMAND, &root), current);
        assert!(!root.join("claude-agent-acp/0.121.0").exists());

        // What an earlier try left of a version is cleared before it is installed.
        let half = root.join("claude-agent-acp/0.121.0/node_modules/left");
        fs::create_dir_all(&half).unwrap();
        assert_eq!(
            keep_current(CLAUDE, &root, &fake_npm(dir.path(), "0.121.0", true)),
            Ok(true)
        );
        assert!(!half.exists());
    }

    #[test]
    fn a_version_that_is_no_folders_name_is_not_installed() {
        let dir = TempDir::new("adapters-version");
        let root = dir.path().join("adapters");
        for said in ["", "../../outside", "latest"] {
            let path = fake_npm(dir.path(), said, true);
            let error = keep_current(CLAUDE, &root, &path).unwrap_err();
            assert_eq!(error, format!("npm named no version: {said:?}"));
        }
        assert_eq!(installed(COMMAND, &root), None);

        // Nor is one started that `current` names without being one, or whose program is gone.
        assert_eq!(
            keep_current(CLAUDE, &root, &fake_npm(dir.path(), "0.120.1", true)),
            Ok(true)
        );
        let current = root.join("claude-agent-acp/current");
        fs::write(&current, "../../outside\n").unwrap();
        assert_eq!(installed(COMMAND, &root), None);
        fs::write(&current, "0.120.1\n").unwrap();
        assert!(installed(COMMAND, &root).is_some());
        fs::remove_dir_all(root.join("claude-agent-acp/0.120.1/node_modules")).unwrap();
        assert_eq!(installed(COMMAND, &root), None);

        // Without `npm` nothing is asked.
        let none = std::env::join_paths([dir.path().join("empty")]).unwrap();
        assert_eq!(
            keep_current(CLAUDE, &root, &none),
            Err("npm is not installed".to_owned())
        );
    }

    #[test]
    fn a_version_is_removed_a_week_after_its_install_unless_it_is_current() {
        let dir = TempDir::new("adapters-old");
        let folder = dir.path().join("claude-agent-acp");
        let aged = SystemTime::now() - KEEP_OLD - Duration::from_secs(60);
        for (version, old) in [("0.118.1", true), ("0.119.2", false), ("0.120.1", true)] {
            let path = folder.join(version);
            fs::create_dir_all(path.join("node_modules")).unwrap();
            if old {
                fs::File::open(&path).unwrap().set_modified(aged).unwrap();
            }
        }
        fs::write(folder.join("current"), "0.120.1").unwrap();

        remove_old(&folder, "0.120.1");

        assert!(!folder.join("0.118.1").exists());
        assert!(folder.join("0.119.2").is_dir());
        assert!(folder.join("0.120.1").is_dir());
        assert!(folder.join("current").is_file());
    }
}
