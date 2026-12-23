//! The check Postil runs itself on a thread's work: the command the engineer set for the
//! repository in Settings, in the thread's worktree. Before Autopilot opens the work's pull request
//! or pushes to it, on the very commit that is then sent ([`Runner::check_work`]); and once a
//! pipeline that is the engineer's to finish completes, to tell them how the work stands
//! ([`Runner::check_own_work`]).

use std::collections::HashMap;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::child::{self, Groups, ShellEnd};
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

/// How much of the end of what a check prints is read, and how many characters of it are told. More
/// is read than told, so that a secret the cut goes through is masked first.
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

/// How the engineer's check of their own pipeline's work went, kept with the pipeline until its
/// work changes ([`Runner::check_own_work`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub(crate) enum OwnCheck {
    /// Running. One a load finds with no live Postil behind it was cut short.
    UnderWay,
    /// It passed at `commit`.
    Passed { command: String, commit: String },
    /// The work is not known to hold, and why.
    Failed { why: String },
    /// Stopped before it was done: the engineer went on with the thread, or closed the project.
    Stopped,
}

/// The checks of the engineer's own pipelines under way, by thread id: each its own, to be stopped
/// alone.
pub(super) type OwnChecks = HashMap<String, Arc<Mutex<Groups>>>;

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
            let ran = runner.run_check(&thread, &command, search_path, &runner.checks);

            Ok(ran.map_or_else(Checked::Not, |()| {
                left_as_it_was(&runner, &home, &thread, tip)
            }))
        };
        self.spawn_job(id, true, job, after);

        Ok(())
    }

    /// Runs the check on the work of pipeline `id`, which completed and is the engineer's to
    /// finish, and keeps with the pipeline how it went (the owner's choice, 2026-12-23). It tells
    /// them, and never holds them up: it takes no lock of the thread, which would count as one of
    /// the repository's live runs, and is stopped by whatever they do there next
    /// ([`Runner::stop_own_check`]). Nothing runs with no command set.
    pub(super) fn check_own_work(self: &Arc<Self>, id: &str) {
        let Some(command) = self.check_command() else {
            return;
        };

        let groups = Arc::new(Mutex::default());
        lock(&self.own_checks).insert(id.to_owned(), Arc::clone(&groups));
        // A project that closed before this check was listed did not stop it.
        if self.slots().closed {
            self.stop_own_check(id);
        }
        self.keep_own_check(id, OwnCheck::UnderWay);

        let (runner, thread, mine) = (Arc::clone(self), id.to_owned(), Arc::clone(&groups));
        let job = move |search_path: &std::ffi::OsStr| {
            runner.run_own_check(&thread, &command, search_path, &mine)
        };
        let (runner, thread) = (Arc::clone(self), id.to_owned());
        let after = move |ended: Option<OwnCheck>| {
            let ended = match ended {
                Some(passed @ OwnCheck::Passed { .. }) => passed,
                _ if lock(&groups).is_closed() => OwnCheck::Stopped,
                Some(ended) => ended,
                None => OwnCheck::Failed {
                    why: "Postil could not run your check".to_owned(),
                },
            };
            {
                // A pipeline that completed again since has another check, which says how it is.
                let mut checks = lock(&runner.own_checks);
                let latest = checks.get(&thread);
                if latest.is_some_and(|latest| !Arc::ptr_eq(latest, &groups)) {
                    return;
                }
                checks.remove(&thread);
            }
            runner.keep_own_check(&thread, ended);
        };
        self.spawn_job(id, false, job, after);
    }

    /// Stops the engineer's check of the work of thread `id`, when one is under way: what they do
    /// there next neither waits for it nor finds it at work in the worktree.
    pub(super) fn stop_own_check(&self, id: &str) {
        let check = lock(&self.own_checks).get(id).cloned();
        if let Some(check) = check {
            lock(&check).close();
        }
    }

    /// Stops every check of an engineer's own pipeline: the project is closing.
    pub(super) fn stop_own_checks(&self) {
        for check in lock(&self.own_checks).values() {
            lock(check).close();
        }
    }

    /// Whether a check of an engineer's own pipeline is under way.
    pub(super) fn checks_own_work(&self) -> bool {
        !lock(&self.own_checks).is_empty()
    }

    /// Keeps `check` with pipeline `id`, and tells the page.
    fn keep_own_check(&self, id: &str, check: OwnCheck) {
        {
            let mut map = lock(&self.pipelines);
            let Some(pipeline) = map.get_mut(id) else {
                return;
            };
            pipeline.own_check = Some(check);
            self.persist_pipelines(&mut map);
        }

        self.pipeline_changed();
    }

    /// Runs `command` on the work of thread `id`, and says how it went: nothing of the work when
    /// it moved on meanwhile, as another window can make it.
    fn run_own_check(
        &self,
        id: &str,
        command: &str,
        search_path: &std::ffi::OsStr,
        groups: &Mutex<Groups>,
    ) -> Result<OwnCheck> {
        if self.thread_busy(id) || self.pull_work_under_way(id) {
            return Ok(OwnCheck::Stopped);
        }

        let home = self.home.clone().ok_or(Error::NoHome)?;
        let Some(thread) = thread::find(&self.repo, id)?
            .filter(|thread| !thread.state.ended() && thread.path.is_dir())
        else {
            return Ok(OwnCheck::Stopped);
        };
        let tip = match thread::check(&self.repo, &home, &thread) {
            Ok(tip) => tip,
            Err(error) => {
                let why = format!("your check did not run: {}", error_chain(&error));

                return Ok(OwnCheck::Failed { why });
            }
        };

        let ran = self.run_check(&thread, command, search_path, groups);
        let moved = !thread.path.is_dir()
            || thread::check(&self.repo, &home, &thread).is_ok_and(|now| now != tip);

        Ok(match ran {
            Err(_) if moved => OwnCheck::Stopped,
            Err(why) => OwnCheck::Failed { why },
            Ok(()) => match left_as_it_was(self, &home, &thread, tip) {
                Checked::Passed(commit) => OwnCheck::Passed {
                    command: redact::tokens(command),
                    commit,
                },
                Checked::Not(why) => OwnCheck::Failed { why },
            },
        })
    }

    /// Runs `command` in the worktree of `thread`, stopped when `groups` is closed: in the sandbox,
    /// and without the credentials a shell may have exported, when the thread is an untrusted one,
    /// as each that Autopilot launched is. The error says why the work is not known to hold.
    fn run_check(
        &self,
        thread: &Thread,
        command: &str,
        search_path: &std::ffi::OsStr,
        groups: &Mutex<Groups>,
    ) -> std::result::Result<(), String> {
        let shown = redact::tokens(command);
        let mode = SandboxMode::for_untrusted(thread.untrusted);
        let mut process = shell(&thread.path, command, mode, &thread.branch)
            .map_err(|error| format!("your check `{shown}` could not be started: {error}"))?;
        process.env("PATH", search_path);

        let limit = *lock(&self.check_limit);

        match child::run_shell(&mut process, limit, READ, groups) {
            ShellEnd::NotStarted(error) => Err(format!(
                "your check `{shown}` could not be started: {error}"
            )),
            ShellEnd::TimedOut => Err(format!(
                "your check `{shown}` was stopped: it ran for {}, the most it may",
                wait_words(limit)
            )),
            ShellEnd::Ended { code, said } => passed(&shown, code, &said),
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
    let mut process = agent_command(
        shell,
        child::shell_args(command),
        worktree,
        mode,
        Some(branch),
    )?;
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

/// Whether the check shown as `shown` passed, by the `code` it exited with; the error says how it
/// did not, with the end of what it `said`.
fn passed(shown: &str, code: Option<i32>, said: &[u8]) -> std::result::Result<(), String> {
    let how = match code {
        Some(0) => return Ok(()),
        Some(code) => format!("failed (exit {code})"),
        None => "was ended before it was done".to_owned(),
    };

    let said = last_words(&String::from_utf8_lossy(said));

    Err(if said.is_empty() {
        format!("your check `{shown}` {how}")
    } else {
        format!("your check `{shown}` {how}: {said}")
    })
}

/// The end of `text` on one line, its secrets masked, at most [`TOLD`] characters.
fn last_words(text: &str) -> String {
    let masked = redact::tokens(text);
    let line = review::one_line(&masked);
    let line = line.trim();
    let count = line.chars().count();
    if count <= TOLD {
        return line.to_owned();
    }

    let end: String = line.chars().skip(count - TOLD).collect();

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
        assert_eq!(told.chars().count(), TOLD + 1);
    }
}
