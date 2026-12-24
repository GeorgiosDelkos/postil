//! What the checks of a piece of work came to: the commands its agents say they ran
//! (`report.rs`), against the execute calls their run logs hold. The log wins over the claim.
//! The rule is the page's (`evidence` in ui/run-checks.js; docs/review-assist.md, "Evidence on the
//! run"), over every turn that did the work rather than one: a later turn may fix what an
//! earlier one's check found, or change files after it passed.

use std::collections::HashMap;
use std::path::PathBuf;

use super::log::{Entry, contains_sensitive_token, shortened};
use crate::acp::{ToolCallStatus, ToolKind};
use crate::notes;
use crate::redact;
use crate::report::{Claimed, Report};
use crate::review;

mod shell;
use shell::{Line, Stashes, Work, may_stash, work_of};

/// `text` on one line, its runs of spaces collapsed: how a claim and a logged command compare. A
/// shell's line continuation is a space.
fn spaced(text: &str) -> String {
    let line = review::one_line(&text.replace("\\\n", " "));

    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The most commands no agent claimed that a pull request's text names. Arbitrary: it keeps the
/// text short.
const MAX_UNCLAIMED: usize = 8;

/// The turns of a piece of work, read in the order they ran.
#[derive(Debug, Default)]
pub(super) struct Evidence {
    calls: Vec<Call>,
    claims: Vec<Claim>,
    /// The folder the turns' shells start in, when known.
    root: Option<String>,
    /// How many entries were read, which orders the ends of the calls.
    read: usize,
}

/// A command an agent claims, once, with the latest word on it.
#[derive(Debug)]
struct Claim {
    command: String,
    result: Claimed,
    /// The entries read by the end of the turn that last claimed it.
    at: usize,
}

/// A tool call as its last report left it.
#[derive(Debug)]
struct Call {
    title: String,
    tool: ToolKind,
    status: ToolCallStatus,
    command: Option<String>,
    exit: Option<i64>,
    /// The entry that first told of it.
    began: usize,
    /// The entry that first said it ended.
    ended_at: Option<usize>,
}

/// What came of a check, as the log has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Passed,
    /// It failed, or exited non-zero whatever its status.
    Failed,
    /// It passed, and an edit, delete or move ended after it.
    Stale,
    /// It had not ended when its turn did.
    Unfinished,
    /// The command succeeded, which does not say that the check in it did: `cargo test | tail`
    /// ([`Line::shows_its_result`]).
    Hidden,
    /// No call ran the command the agent names.
    NotSeen,
}

/// A check: a command an agent claims, or one of the known kinds of check that it ran.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Check {
    pub(super) command: String,
    /// What the agent says came of it; `None` for a command it did not name.
    pub(super) claim: Option<Claimed>,
    pub(super) state: State,
    /// Whether it no longer counts, passed or not: the same check, or a wider one, passed since.
    pub(super) settled: bool,
}

impl Call {
    fn end(&mut self, status: ToolCallStatus, at: usize) {
        let over = matches!(status, ToolCallStatus::Completed | ToolCallStatus::Failed);
        self.status = status;
        self.ended_at = over.then(|| self.ended_at.unwrap_or(at));
    }

    fn succeeded(&self) -> bool {
        self.status == ToolCallStatus::Completed && self.exit.is_none_or(|code| code == 0)
    }

    /// The command it ran. One whose agent gave none goes by its title, less its backticks.
    fn ran(&self) -> &str {
        self.command.as_deref().unwrap_or_else(|| {
            let title = self.title.trim();
            let bare = title.strip_prefix('`').and_then(|t| t.strip_suffix('`'));

            bare.unwrap_or(title)
        })
    }
}

impl Evidence {
    /// For turns whose agents work in `root`.
    pub(super) fn of_work_in(root: Option<PathBuf>) -> Self {
        Self {
            root: root.map(|root| root.to_string_lossy().into_owned()),
            ..Self::default()
        }
    }

    /// Reads the next turn: its log's `entries`, and the `report` it ended on.
    pub(super) fn read(&mut self, entries: &[Entry], report: Option<&Report>) {
        // An agent's ids are its own: another turn may use them again.
        let mut ids: HashMap<&str, usize> = HashMap::new();
        for entry in entries {
            self.read += 1;
            self.read_call(entry, &mut ids);
        }

        for check in report.map_or(&[][..], |report| &report.checks) {
            let command = spaced(&check.command);
            if command.is_empty() {
                continue;
            }

            self.claims.retain(|known| known.command != command);
            self.claims.push(Claim {
                command,
                result: check.result.clone(),
                at: self.read,
            });
        }
    }

    /// Takes in `entry` when it is about a tool call; `ids` are the calls of its turn.
    fn read_call<'a>(&mut self, entry: &'a Entry, ids: &mut HashMap<&'a str, usize>) {
        let at = self.read;
        match entry {
            Entry::Tool {
                id,
                title,
                tool,
                status,
                command,
                exit,
                ..
            } => {
                // An agent may report the same call twice; the second report replaces the first.
                let known = ids.get(id.as_str()).copied();
                let mut call = Call {
                    title: title.clone(),
                    tool: *tool,
                    status: *status,
                    command: command.clone(),
                    exit: *exit,
                    began: known.map_or(at, |known| self.calls[known].began),
                    ended_at: known.and_then(|known| self.calls[known].ended_at),
                };
                call.end(*status, at);

                if let Some(known) = known {
                    self.calls[known] = call;
                } else {
                    ids.insert(id, self.calls.len());
                    self.calls.push(call);
                }
            }
            Entry::ToolUpdate {
                id,
                title,
                tool,
                status,
                command,
                exit,
                ..
            } => {
                let Some(call) = ids.get(id.as_str()).map(|known| &mut self.calls[*known]) else {
                    return;
                };
                if let Some(title) = title {
                    call.title.clone_from(title);
                }

                if let Some(tool) = tool {
                    call.tool = *tool;
                }

                if command.is_some() {
                    call.command.clone_from(command);
                }

                if exit.is_some() {
                    call.exit = *exit;
                }

                if let Some(status) = status {
                    call.end(*status, at);
                }
            }
            _ => {}
        }
    }

    /// The checks: those claimed, then the commands no agent claimed that run a check of a kind
    /// Postil knows ([`work_of`]), each once, by its last call. One of the latter that
    /// did not pass and is settled since is left out: it was a step on the way.
    pub(super) fn checks(&self) -> Vec<Check> {
        let runs: Vec<Execution<'_>> = self.executions();
        let last_run = |command: &str| runs.iter().rfind(|run| run.command == command);
        let settled = |work: &[Work], after: usize| {
            let passed: Vec<Work> = runs
                .iter()
                .filter(|run| run.passed() && run.call.ended_at.is_some_and(|ended| ended > after))
                .flat_map(|run| run.work.iter().cloned())
                .collect();

            Work::all_covered(work, &passed)
        };

        // A claim is its turn's last word on the work: only a later turn's pass settles it.
        let mut checks: Vec<Check> = self
            .claims
            .iter()
            .map(|claim| {
                // The run's own work, when there is one: a claim has lost its line breaks.
                let work = last_run(&claim.command).map_or_else(
                    || work_of(&claim.command, self.root.as_deref()).0,
                    |run| run.work.clone(),
                );
                // `cargo test`, run as `cd <the worktree> && cargo test`.
                let run = runs.iter().rfind(|run| {
                    run.command == claim.command || (!work.is_empty() && run.work == work)
                });
                let state = run.map_or(State::NotSeen, |run| run.state);

                Check {
                    command: claim.command.clone(),
                    claim: Some(claim.result.clone()),
                    state,
                    settled: settled(&work, claim.at),
                }
            })
            .collect();
        for run in runs.iter().filter(|run| run.checks) {
            if checks.iter().any(|check| check.command == run.command) {
                continue;
            }

            let Some(run) = last_run(&run.command) else {
                continue;
            };
            let after = run.call.ended_at.unwrap_or(run.call.began);
            if !run.passed() && settled(&run.work, after) {
                continue;
            }

            checks.push(Check {
                command: run.command.clone(),
                claim: None,
                state: run.state,
                settled: false,
            });
        }

        checks
    }

    /// The execute calls, each with what its command came to.
    fn executions(&self) -> Vec<Execution<'_>> {
        let last_edit = self
            .calls
            .iter()
            .filter(|call| {
                call.status == ToolCallStatus::Completed
                    && matches!(
                        call.tool,
                        ToolKind::Edit | ToolKind::Delete | ToolKind::Move
                    )
            })
            .filter_map(|edit| edit.ended_at)
            .max();

        // A pass without the work's changes, put away or perhaps so, says nothing of them. What did
        // not pass stays: it may have run with them.
        let mut away = false;
        let mut runs = Vec::new();
        for call in self.calls.iter().filter(|c| c.tool == ToolKind::Execute) {
            let stashes = Line::read(call.ran()).map_or_else(
                || {
                    let puts = may_stash(call.ran());
                    Stashes {
                        away: away || puts,
                        puts,
                        apart: away,
                    }
                },
                |line| line.stashes(away),
            );
            away = if call.succeeded() {
                stashes.away
            } else {
                away || stashes.puts
            };

            let run = Execution::of(call, last_edit, self.root.as_deref());
            if !(run.passed() && stashes.apart) {
                runs.push(run);
            }
        }

        runs
    }
}

/// An execute call, read for the checks it ran.
struct Execution<'a> {
    call: &'a Call,
    /// Its command on one line, as a claim names it.
    command: String,
    /// What must pass for it to be settled, and whether that is a check of a known kind.
    work: Vec<Work>,
    checks: bool,
    state: State,
}

impl<'a> Execution<'a> {
    /// Reads `call`, with the last edit of the work ending at entry `last_edit`.
    fn of(call: &'a Call, last_edit: Option<usize>, root: Option<&str>) -> Self {
        let ran = call.ran();
        let shows = || Line::read(ran).is_some_and(|line| line.shows_its_result());
        let (work, checks) = work_of(ran, root);
        let state =
            if call.status == ToolCallStatus::Failed || call.exit.is_some_and(|code| code != 0) {
                State::Failed
            } else {
                match call.ended_at {
                    None => State::Unfinished,
                    Some(_) if !shows() => State::Hidden,
                    Some(ended) if last_edit.is_some_and(|edit| edit > ended) => State::Stale,
                    Some(_) => State::Passed,
                }
            };

        Self {
            call,
            command: spaced(ran),
            work,
            checks,
            state,
        }
    }

    fn passed(&self) -> bool {
        matches!(self.state, State::Passed | State::Stale)
    }
}

/// Whether `command` may hold a secret, and so is named nowhere.
fn may_hold_secret(command: &str) -> bool {
    contains_sensitive_token(command) || redact::tokens(command) != command
}

/// Why `checks` do not show that the work holds, in words that follow "Left for you: "; `None`
/// when one ran to its end and the log shows that each passed, or that it was settled since.
pub(super) fn unproven(checks: &[Check]) -> Option<String> {
    let failed = |check: &&Check| {
        check.state == State::Failed
            || (check.state == State::NotSeen && check.claim == Some(Claimed::Failed))
    };
    let open = || {
        checks
            .iter()
            .filter(|check| !check.settled && !matches!(check.state, State::Passed | State::Stale))
    };
    if let Some(check) = open().find(failed).or_else(|| open().next()) {
        let name = if may_hold_secret(&check.command) {
            "a check".to_owned()
        } else {
            let command = notes::code_span(&shortened(check.command.clone()));
            format!("the check {command}")
        };

        return Some(match (check.state, &check.claim) {
            (State::NotSeen, Some(Claimed::Failed)) => format!("{name} failed, the agent says"),
            (State::NotSeen, _) => {
                format!("the agent says {name} passed, and its run log does not show it")
            }
            (State::Unfinished, _) => format!("{name} had not ended when its turn did"),
            (State::Hidden, _) => {
                format!("{name} may have failed: the command around it hides its result")
            }
            _ => format!("{name} failed"),
        });
    }

    let ran = checks
        .iter()
        .any(|check| matches!(check.state, State::Passed | State::Stale));

    (!ran).then(|| "the run log shows no check that ran to its end".to_owned())
}

/// The `### Verification` section of a pull request's prefilled text: what the log says of each
/// of `checks`, and `plan_tests` as a list to tick. A failed command that no agent claimed is left
/// out: it may be a step on the way. `None` for `checks` is a log that could not be read.
pub(super) fn verification(checks: Option<&[Check]>, plan_tests: &[String]) -> Option<String> {
    let mut unclaimed = 0;
    let mut lines: Vec<String> = Vec::new();
    if checks.is_none() {
        lines
            .push("- What the checks came to is not known: a run log could not be read".to_owned());
    }

    for check in checks.unwrap_or_default() {
        let secret = may_hold_secret(&check.command);
        let command = if check.claim.is_some() {
            if secret {
                "a command not shown, as it may hold a secret".to_owned()
            } else {
                notes::code_span(&check.command)
            }
        } else {
            if secret || check.state == State::Failed || unclaimed == MAX_UNCLAIMED {
                continue;
            }

            unclaimed += 1;
            notes::code_span(&shortened(check.command.clone()))
        };
        let state = match (check.state, &check.claim) {
            (State::Passed, _) => "Passed",
            (State::Failed, _) => "Failed",
            (State::Stale, _) => "Passed, before a later edit",
            (State::Unfinished, _) => "Not finished",
            (State::Hidden, _) => "Ran, its result hidden by the command around it",
            (State::NotSeen, Some(Claimed::Failed)) => "Failed by the agent's word, not in its log",
            (State::NotSeen, _) => "Passed by the agent's word, not in its log",
        };
        lines.push(format!("- {state}: {command}"));
    }

    for test in plan_tests {
        let clean = spaced(test);
        if !clean.is_empty() {
            lines.push(format!("- [ ] {clean}"));
        }
    }

    (!lines.is_empty()).then(|| lines.join("\n"))
}

#[cfg(test)]
mod tests;
