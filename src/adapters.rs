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
//! ~/.postil/adapters/<bin>/failed                           why the last check failed
//! ~/.postil/adapters/<bin>/.new-<pid>                       an install under way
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
//! - A version's folder is whole from the moment it has its name: `npm` installs into
//!   `.new-<pid>`, which takes the version's name only once the install succeeded and left the
//!   program, and `current` is replaced whole after that. An `npm` that outlives the app that
//!   started it writes on in a folder no other app installs into.
//! - Every change is made under `lock`, so two windows do not install at once.
//! - A version's folder is removed only [`KEEP_OLD`] after another took its place: an agent
//!   started from it goes on starting programs out of it. The time is kept as the folder's own,
//!   set when `current` leaves it.
//! - A check that fails leaves its reason in `failed`, which the next that succeeds removes:
//!   the agents then start as before, and nothing else says so.
//! - A version is a name of one folder: [`is_version`] refuses what holds a `/` or starts
//!   with a `.`, whoever wrote it.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use serde::Serialize;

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

/// How long `npm install` may take. Arbitrary: Claude's adapter is some 420 MB installed
/// (0.120.1), minutes on a slow link.
const INSTALL_TIMEOUT: Duration = Duration::from_mins(15);

/// How long a version is kept after another took its place. Arbitrary: longer than most agents
/// stay open, and short enough that Claude's adapter, released every two days or so in December
/// 2026, leaves two or three copies.
const KEEP_OLD: Duration = Duration::from_hours(3 * 24);

/// How long a folder an install was under way in is kept. Arbitrary: well past
/// [`INSTALL_TIMEOUT`], so none still written to is removed.
const KEEP_UNFINISHED: Duration = Duration::from_hours(1);

/// What is kept of what `npm` prints: a version, or the start of its errors.
const MAX_OUTPUT: usize = 4096;

/// What the settings show of why a check failed, in characters. Arbitrary: a line of a hover
/// text.
const MAX_REASON: usize = 200;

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

/// The version of each adapter that agents start now, in [`ADAPTERS`]' order: what the models an
/// agent offers may change with, whichever window installed it.
pub(crate) fn current_versions(root: &Path) -> Vec<Option<String>> {
    ADAPTERS
        .iter()
        .map(|adapter| adapter.current(root))
        .collect()
}

/// What the settings say of the adapter Postil keeps for one agent.
#[derive(Debug, Serialize, PartialEq, Eq)]
pub(crate) struct Status {
    /// The version agents start; `None` until a first install is done, while the agent starts
    /// through `npx`.
    version: Option<String>,
    /// Why the last check failed, when it did.
    failed: Option<String>,
}

/// The adapter kept under `root` for the catalog's agent `agent`: `None` for an agent that has
/// none.
pub(crate) fn status(agent: &str, root: &Path) -> Option<Status> {
    let adapter = ADAPTERS.iter().find(|adapter| adapter.agent == agent)?;
    let failed = fs::read_to_string(adapter.folder(root).join("failed")).ok();
    // Its first line: npm goes on with a stack trace, which the file keeps.
    let reason = |text: String| {
        let line: String = text
            .lines()
            .next()?
            .trim()
            .chars()
            .take(MAX_REASON)
            .collect();

        (!line.is_empty()).then_some(line)
    };

    Some(Status {
        version: adapter.current(root),
        failed: failed.and_then(reason),
    })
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
/// install that failed. The current version stays as it was, and the reason is left in the
/// adapter's `failed`.
pub(crate) fn keep_current(
    adapter: &Adapter,
    root: &Path,
    search_path: &OsStr,
) -> Result<bool, String> {
    let folder = adapter.folder(root);
    fs::create_dir_all(&folder)
        .map_err(|error| format!("cannot make {}: {error}", folder.display()))?;
    // Another window at it is no failure of this check.
    let _lock = files::lock(&root.join("lock"))
        .map_err(|error| format!("the adapters are locked: {error}"))?;

    let kept = update(adapter, root, search_path);
    let failed = folder.join("failed");
    match &kept {
        Ok(_) => drop(fs::remove_file(failed)),
        // npm masks a registry's password itself; a token something else printed is masked too.
        Err(error) => drop(files::write_atomically(
            &failed,
            crate::redact::tokens(error).as_bytes(),
        )),
    }

    kept
}

/// [`keep_current`], under the lock and with the adapter's folder made.
fn update(adapter: &Adapter, root: &Path, search_path: &OsStr) -> Result<bool, String> {
    let npm = agents::find_program("npm", search_path).ok_or("npm is not installed")?;
    let npm = |args: &[&OsStr], timeout| run_npm(&npm, root, search_path, args, timeout);
    let folder = adapter.folder(root);

    let view: [&OsStr; 5] = [
        "view".as_ref(),
        "--prefix".as_ref(),
        root.as_ref(),
        adapter.package.as_ref(),
        "version".as_ref(),
    ];
    let said = npm(&view, VIEW_TIMEOUT)?;
    // In quotes with `json=true` in the engineer's `.npmrc`.
    let latest = said.trim().trim_matches('"');
    if !is_version(latest) {
        return Err(format!("npm named no version: {latest:?}"));
    }

    let before = adapter.current(root);
    let program = adapter.program(root, latest);
    if before.as_deref() == Some(latest) && agents::is_executable(&program) {
        remove_old(&folder, latest);

        return Ok(false);
    }

    // Not into the version's own folder: an `npm` a closed app left running may write there
    // still, and a folder with a version's name is whole.
    let new = folder.join(format!(".new-{}", std::process::id()));
    let clear = |path: &Path| {
        remove_folder(path).map_err(|error| format!("cannot clear {}: {error}", path.display()))
    };
    clear(&new)?;

    let package = format!("{}@{latest}", adapter.package);
    let install: [&OsStr; 7] = [
        "install".as_ref(),
        "--prefix".as_ref(),
        new.as_ref(),
        // Neither adapter has a script to run (checked 2026-12-29), and one added later would
        // run unasked, as this user.
        "--ignore-scripts".as_ref(),
        "--no-audit".as_ref(),
        "--no-fund".as_ref(),
        package.as_ref(),
    ];
    let into = folder.join(latest);
    let installed = npm(&install, INSTALL_TIMEOUT).and_then(|_| {
        // What stands under the version's name is not the current one, or lost its program.
        clear(&into)?;
        fs::rename(&new, &into).map_err(|error| format!("cannot keep {package}: {error}"))?;
        if agents::is_executable(&program) {
            Ok(())
        } else {
            Err(format!("{package} installed no {}", adapter.bin))
        }
    });
    if let Err(error) = installed {
        drop(remove_folder(&new));
        drop(remove_folder(&into));

        return Err(error);
    }

    files::write_atomically(&folder.join("current"), latest.as_bytes())
        .map_err(|error| format!("cannot name {latest} the current version: {error}"))?;
    // From now the version it replaces is kept for [`KEEP_OLD`].
    if let Some(before) = before.filter(|before| before != latest) {
        drop(touch(&folder.join(before)));
    }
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
        // Its start: npm names the error first, and goes on with a stack trace.
        stderr: Some(Keep::Head(MAX_OUTPUT)),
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

/// Sets the time `folder` was last changed to now.
fn touch(folder: &Path) -> io::Result<()> {
    fs::File::open(folder)?.set_modified(SystemTime::now())
}

/// Removes the versions in `folder` that another took the place of more than [`KEEP_OLD`]
/// ago, but for `current`, and the folders of installs that did not finish
/// ([`KEEP_UNFINISHED`]). One that cannot be read or removed stays: the next check tries again.
fn remove_old(folder: &Path, current: &str) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    let older = |path: &Path, than: Duration| {
        let changed = path.metadata().and_then(|meta| meta.modified());

        changed.is_ok_and(|at| {
            SystemTime::now()
                .duration_since(at)
                .is_ok_and(|age| age > than)
        })
    };

    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let unfinished = name.as_encoded_bytes().starts_with(b".new-");
        let keep = if unfinished {
            KEEP_UNFINISHED
        } else {
            KEEP_OLD
        };
        if path.is_dir() && name != current && older(&path, keep) {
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

    /// The names in `folder`, in order.
    fn names(folder: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();

        names
    }

    #[test]
    fn the_latest_release_is_installed_once_and_started_from_then_on() {
        let dir = TempDir::new("adapters-installed");
        let root = dir.path().join("adapters");
        let folder = root.join("claude-agent-acp");
        let path = fake_npm(dir.path(), "0.120.1", true);
        assert_eq!(installed(COMMAND, &root), None);

        assert_eq!(keep_current(CLAUDE, &root, &path), Ok(true));
        let program = folder.join("0.120.1/node_modules/.bin/claude-agent-acp");
        assert_eq!(installed(COMMAND, &root), Some(program));
        assert_eq!(installed("npx -y @zed-industries/codex-acp", &root), None);
        assert_eq!(installed(&format!("{COMMAND} --beta"), &root), None);

        // Both commands ran in Postil's folder and took their project from `--prefix`, so no
        // repository's `.npmrc` was read. The install went into a folder of this process's,
        // which is the version's now.
        let at = root.canonicalize().unwrap().display().to_string();
        let prefix = root.display();
        let package = "@agentclientprotocol/claude-agent-acp";
        let own = std::process::id();
        assert_eq!(
            calls(dir.path()),
            [
                format!("{at}: view --prefix {prefix} {package} version"),
                format!(
                    "{at}: install --prefix {prefix}/claude-agent-acp/.new-{own} \
                     --ignore-scripts --no-audit --no-fund {package}@0.120.1"
                ),
            ]
        );
        assert_eq!(names(&folder), ["0.120.1", "current"]);

        // The same release again: asked about, not installed. In quotes too, as `json=true` in
        // the engineer's `.npmrc` makes npm print it.
        assert_eq!(keep_current(CLAUDE, &root, &path), Ok(false));
        let quoted = fake_npm(dir.path(), "\"0.120.1\"", true);
        assert_eq!(keep_current(CLAUDE, &root, &quoted), Ok(false));
        assert_eq!(calls(dir.path()).len(), 4);

        // A newer one is installed beside it, and the older stays for the agents it started.
        let path = fake_npm(dir.path(), "0.121.0", true);
        assert_eq!(keep_current(CLAUDE, &root, &path), Ok(true));
        let newer = folder.join("0.121.0/node_modules/.bin/claude-agent-acp");
        assert_eq!(installed(COMMAND, &root), Some(newer));
        assert_eq!(names(&folder), ["0.120.1", "0.121.0", "current"]);
        assert_eq!(current_versions(&root), [Some("0.121.0".to_owned()), None]);
    }

    #[test]
    fn a_failed_install_leaves_the_current_version_and_says_why() {
        let dir = TempDir::new("adapters-failed");
        let root = dir.path().join("adapters");
        let folder = root.join("claude-agent-acp");
        let first = fake_npm(dir.path(), "0.120.1", true);
        assert_eq!(keep_current(CLAUDE, &root, &first), Ok(true));
        let current = installed(COMMAND, &root);

        let failing = fake_npm(dir.path(), "0.121.0", false);
        let error = keep_current(CLAUDE, &root, &failing).unwrap_err();
        assert_eq!(error, "npm failed: no such release");
        assert_eq!(installed(COMMAND, &root), current);
        // Nothing of the install is left, and why is there to read until a check succeeds.
        assert_eq!(names(&folder), ["0.120.1", "current", "failed"]);
        assert_eq!(fs::read_to_string(folder.join("failed")).unwrap(), error);
        // The settings say both: what agents start, and that it could not be brought up to date.
        let said = |version: &str, failed: Option<&str>| {
            Some(Status {
                version: Some(version.to_owned()),
                failed: failed.map(str::to_owned),
            })
        };
        assert_eq!(status("Claude", &root), said("0.120.1", Some(&error)));
        let nothing = Status {
            version: None,
            failed: None,
        };
        assert_eq!(status("Codex", &root), Some(nothing));
        assert_eq!(status("Grok", &root), None);
        // As the page reads it (`ui/settings.js`, `adapterLines`).
        assert_eq!(
            serde_json::to_value(status("Claude", &root)).unwrap(),
            serde_json::json!({ "version": "0.120.1", "failed": error })
        );
        // Of a long failure, the settings show the first line, cut; the file keeps it all.
        let long = format!("npm failed: {}\n    at stack (node:1:1)\n", "x".repeat(500));
        fs::write(folder.join("failed"), &long).unwrap();
        let shown = status("Claude", &root).unwrap().failed.unwrap();
        assert_eq!(shown, long[..MAX_REASON]);
        fs::write(folder.join("failed"), " \n").unwrap();
        assert_eq!(status("Claude", &root), said("0.120.1", None));
        fs::write(folder.join("failed"), &error).unwrap();

        // What stands under a version's name without being the current one is replaced.
        let half = folder.join("0.121.0/node_modules/left");
        fs::create_dir_all(&half).unwrap();
        let second = fake_npm(dir.path(), "0.121.0", true);
        assert_eq!(keep_current(CLAUDE, &root, &second), Ok(true));
        assert!(!half.exists());
        assert_eq!(names(&folder), ["0.120.1", "0.121.0", "current"]);
        assert_eq!(status("Claude", &root), said("0.121.0", None));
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
        let path = fake_npm(dir.path(), "0.120.1", true);
        assert_eq!(keep_current(CLAUDE, &root, &path), Ok(true));
        let current = root.join("claude-agent-acp/current");
        fs::write(&current, "../../outside\n").unwrap();
        assert_eq!(installed(COMMAND, &root), None);
        fs::write(&current, "0.120.1\n").unwrap();
        assert!(installed(COMMAND, &root).is_some());
        fs::remove_dir_all(root.join("claude-agent-acp/0.120.1/node_modules")).unwrap();
        assert_eq!(installed(COMMAND, &root), None);
        // The next check installs it again.
        assert_eq!(keep_current(CLAUDE, &root, &path), Ok(true));
        assert!(installed(COMMAND, &root).is_some());

        // Without `npm` nothing is asked.
        let none = std::env::join_paths([dir.path().join("empty")]).unwrap();
        let error = keep_current(CLAUDE, &root, &none).unwrap_err();
        assert_eq!(error, "npm is not installed");
    }

    #[test]
    fn a_version_is_removed_three_days_after_another_took_its_place() {
        let dir = TempDir::new("adapters-old");
        let root = dir.path().join("adapters");
        let folder = root.join("claude-agent-acp");
        let age = |name: &str, by: Duration| {
            let at = SystemTime::now() - by - Duration::from_secs(60);
            let file = fs::File::open(folder.join(name)).unwrap();
            file.set_modified(at).unwrap();
        };

        // Installed long ago, and the current one until now: agents run from it.
        let older = fake_npm(dir.path(), "0.16.0", true);
        assert_eq!(keep_current(CLAUDE, &root, &older), Ok(true));
        age("0.16.0", KEEP_OLD);
        assert_eq!(keep_current(CLAUDE, &root, &older), Ok(false));
        assert!(folder.join("0.16.0").is_dir());

        // Replaced: kept from that moment, not from its install.
        let newer = fake_npm(dir.path(), "0.17.0", true);
        assert_eq!(keep_current(CLAUDE, &root, &newer), Ok(true));
        assert_eq!(keep_current(CLAUDE, &root, &newer), Ok(false));
        assert_eq!(names(&folder), ["0.16.0", "0.17.0", "current"]);

        // Three days on it goes, with what an install that never finished left. The current
        // version stays however old, and so does an install that may still be under way.
        fs::create_dir_all(folder.join(".new-1/node_modules")).unwrap();
        fs::create_dir_all(folder.join(".new-2/node_modules")).unwrap();
        age("0.16.0", KEEP_OLD);
        age("0.17.0", KEEP_OLD);
        age(".new-1", KEEP_UNFINISHED);
        assert_eq!(keep_current(CLAUDE, &root, &newer), Ok(false));
        assert_eq!(names(&folder), [".new-2", "0.17.0", "current"]);
        assert!(installed(COMMAND, &root).is_some());
    }
}
