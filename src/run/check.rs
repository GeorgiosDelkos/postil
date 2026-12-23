//! The check Postil runs itself on a thread's work before Autopilot opens its pull request or
//! pushes to it: the command the engineer set for the repository in Settings, in the thread's
//! worktree, on the very commit that is then sent.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use crate::child::{self, Exit, Keep, Limits, Outcome};
use crate::error::{Error, Result, error_chain};
use crate::redact;
use crate::review;
use crate::run::Runner;
use crate::run::pipeline::wait_words;
use crate::run::pull::PullWork;
use crate::sandbox::{INHERITED_SECRETS, SandboxMode, agent_command};
use crate::sync::lock;
use crate::thread::{self, Thread};

/// How long a check may run (the owner's choice, 2026-12-23).
pub(super) const CHECK_LIMIT: Duration = Duration::from_mins(15);

/// How much of the end of each of a check's streams is read, and how many characters of it are
/// told. More is read than told, so that a secret the cut goes through is masked first.
const READ: usize = 16 * 1024;
const TOLD: usize = 300;

/// The command that checks the repository's work, as the settings have it now; `None` when none
/// is set.
pub(crate) type CheckCommand = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// What came of a check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Checked {
    /// It passed on this commit, and left the worktree as it was.
    Passed(String),
    /// The work is not known to hold, and why.
    Not(String),
}

impl Runner {
    /// Wires what gives the command that checks the repository's work
    /// (`Runner::take_autopilot_step`).
    pub(crate) fn set_check_command(&self, command: CheckCommand) {
        *lock(&self.check_command) = Some(command);
    }

    /// The command that checks the repository's work, if one is set.
    pub(super) fn check_command(&self) -> Option<String> {
        let command = lock(&self.check_command).clone()?;

        command()
    }

    /// Makes a check run at most `limit`, in place of [`CHECK_LIMIT`].
    #[cfg(test)]
    pub(crate) fn limit_check(&self, limit: Duration) {
        *lock(&self.check_limit) = limit;
    }

    /// Runs `command` on the work of thread `id`, on a thread of its own and as pull request work
    /// that holds the thread's lock, then calls `after` with what came of it, the lock let go:
    /// `None` when Postil itself failed. Not called when this returns an error, as nothing was
    /// started.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when there is no open thread `id`, or none with its worktree on
    /// disk; as [`Runner::refuse_during_pull_work`], [`Runner::hold_idle_thread`] and
    /// [`thread::check`].
    pub(super) fn check_work(
        self: &Arc<Self>,
        id: &str,
        command: String,
        after: impl FnOnce(Option<Checked>) + Send + 'static,
    ) -> Result<()> {
        self.refuse_during_pull_work(id)?;

        let home = self.home.clone().ok_or(Error::NoHome)?;
        let held = self.hold_idle_thread(id)?;
        let thread = thread::find(&self.repo, id)?
            .filter(|thread| !thread.state.ended())
            .ok_or_else(|| Error::BadRequest(format!("there is no open thread {id}")))?;
        let tip = thread::check(&self.repo, &home, &thread)?;
        if !thread.path.is_dir() {
            return Err(Error::BadRequest(format!(
                "the worktree of {id} is not on disk"
            )));
        }

        self.begin_pull_work(id, PullWork::RunningCheck)?;

        let runner = Arc::clone(self);
        let job = move |search_path: &std::ffi::OsStr| {
            let _held = held;
            let ran = runner.run_check(&thread, &command, search_path);

            Ok(ran.map_or_else(Checked::Not, |()| {
                left_as_it_was(&runner, &home, &thread, tip)
            }))
        };
        self.spawn_job(id, true, job, after);

        Ok(())
    }

    /// Runs `command` in the worktree of `thread`: in the sandbox, and without the credentials a
    /// shell may have exported, when the thread is of a pull request's checkout. The error says
    /// why the work is not known to hold.
    fn run_check(
        &self,
        thread: &Thread,
        command: &str,
        search_path: &std::ffi::OsStr,
    ) -> std::result::Result<(), String> {
        let shown = redact::tokens(command);
        let mode = SandboxMode::for_untrusted(thread.untrusted);
        let mut process = shell(&thread.path, command, mode, &thread.branch)
            .map_err(|error| format!("your check `{shown}` could not be started: {error}"))?;
        process.env("PATH", search_path);

        let limit = *lock(&self.check_limit);
        let limits = Limits {
            timeout: limit,
            stdout: Keep::Tail(READ),
            stderr: Some(Keep::Tail(READ)),
            end_group: true,
        };

        match child::run(&mut process, None, &limits, Some(&self.checks)) {
            Outcome::NotStarted(error) => Err(format!(
                "your check `{shown}` could not be started: {error}"
            )),
            Outcome::TimedOut => Err(format!(
                "your check `{shown}` was stopped: it ran for {}, the most it may",
                wait_words(limit)
            )),
            Outcome::Exited(exit) => passed(&shown, &exit),
        }
    }
}

/// `command` as a shell runs it in `worktree`, whose thread is on `branch`.
fn shell(
    worktree: &Path,
    command: &str,
    mode: SandboxMode,
    branch: &str,
) -> std::io::Result<Command> {
    let shell = Path::new("/bin/sh");
    let mut process = agent_command(shell, ["-c", command], worktree, mode, Some(branch))?;
    process.current_dir(worktree);

    // Its git works in the worktree, as an agent's does (`acp::connection`).
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_QUARANTINE_PATH",
    ] {
        process.env_remove(name);
    }

    if mode != SandboxMode::None {
        for secret in INHERITED_SECRETS {
            process.env_remove(secret);
        }
    }

    Ok(process)
}

/// Whether the check shown as `shown` passed, by how it left; the error says how it did not, with
/// the end of what it printed.
fn passed(shown: &str, exit: &Exit) -> std::result::Result<(), String> {
    let how = match exit.status {
        Some(status) if status.success() => return Ok(()),
        Some(status) => match status.code() {
            Some(code) => format!("failed (exit {code})"),
            None => "was ended before it was done".to_owned(),
        },
        None => "ended, and how is not known".to_owned(),
    };

    // What a check says of its failure is on either stream: most print the reason to standard
    // error, and test runners to standard output.
    let said = [&exit.stdout, &exit.stderr]
        .map(|stream| last_words(&String::from_utf8_lossy(stream)))
        .into_iter()
        .filter(|words| !words.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");

    Err(if said.is_empty() {
        format!("your check `{shown}` {how}")
    } else {
        format!("your check `{shown}` {how}: {said}")
    })
}

/// The end of `text` on one line, its secrets masked, at most half of [`TOLD`] characters.
fn last_words(text: &str) -> String {
    let masked = redact::tokens(text);
    let line = review::one_line(&masked);
    let line = line.trim();
    let count = line.chars().count();
    let most = TOLD / 2;
    if count <= most {
        return line.to_owned();
    }

    let end: String = line.chars().skip(count - most).collect();

    format!("…{}", end.trim_start())
}

/// What a check that passed on the work of `thread` at `tip` is worth: nothing once the worktree
/// is not as it was, since what passed is then not what would be sent.
fn left_as_it_was(runner: &Runner, home: &Path, thread: &Thread, tip: String) -> Checked {
    match thread::check(&runner.repo, home, thread) {
        Ok(now) if now == tip => Checked::Passed(tip),
        Ok(_) => Checked::Not("your check passed, and left another commit checked out".to_owned()),
        Err(error) => Checked::Not(format!(
            "your check passed, and left its worktree changed: {}",
            error_chain(&error)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names `mode` starts a check without.
    fn removed(mode: SandboxMode) -> Vec<String> {
        shell(Path::new("/tmp"), "true", mode, "postil/r1")
            .unwrap()
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_check_of_a_pull_request_s_checkout_gets_no_exported_credentials() {
        let own = removed(SandboxMode::None);
        let theirs = removed(SandboxMode::UntrustedWorktree);

        assert!(own.contains(&"GIT_DIR".to_owned()), "{own:?}");
        for secret in INHERITED_SECRETS {
            assert!(!own.contains(&secret.to_owned()), "{secret}");
            assert!(theirs.contains(&secret.to_owned()), "{secret}");
        }
    }

    #[test]
    fn the_end_of_what_a_check_said_is_one_masked_line() {
        assert_eq!(last_words(" a\n\n b\t\n"), "a  b");

        let long = format!("{} TOKEN=abc the end", "x".repeat(400));
        let told = last_words(&long);
        assert!(
            told.starts_with('…') && told.ends_with("TOKEN=*** the end"),
            "{told}"
        );
        assert_eq!(told.chars().count(), TOLD / 2 + 1);
    }
}
