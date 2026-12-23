//! What the checks of a piece of work came to: the commands its agents say they ran
//! (`report.rs`), against the execute calls their run logs hold. The log wins over the claim.
//! The rule is the page's (`evidence` in ui/run.js; docs/review-assist.md, "Evidence on the
//! run"), over every turn that did the work rather than one: a later turn may fix what an
//! earlier one's check found, or change files after it passed.

use std::collections::HashMap;

use super::log::{Entry, contains_sensitive_token, is_verification_command, shortened};
use crate::acp::{ToolCallStatus, ToolKind};
use crate::notes;
use crate::redact;
use crate::report::{Claimed, Report};
use crate::review;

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
    /// Each command claimed, once, with the latest word on it.
    claims: Vec<(String, Claimed)>,
    /// How many entries were read, which orders the ends of the calls.
    read: usize,
}

/// A tool call as its last report left it.
#[derive(Debug)]
struct Call {
    title: String,
    tool: ToolKind,
    status: ToolCallStatus,
    command: Option<String>,
    exit: Option<i64>,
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
    /// ([`hides_its_check`]).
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
}

impl Call {
    fn end(&mut self, status: ToolCallStatus, at: usize) {
        let over = matches!(status, ToolCallStatus::Completed | ToolCallStatus::Failed);
        self.status = status;
        self.ended_at = over.then(|| self.ended_at.unwrap_or(at));
    }

    /// Whether it ran `command`. A call whose agent gave no command goes by its title.
    fn ran(&self, command: &str) -> bool {
        let Some(ran) = &self.command else {
            let title = spaced(&self.title);
            let bare = title.strip_prefix('`').and_then(|t| t.strip_suffix('`'));

            return title == command || bare == Some(command);
        };

        spaced(ran) == command
    }
}

impl Evidence {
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

            let claim = check.result.clone();
            match self.claims.iter_mut().find(|(known, _)| *known == command) {
                Some(known) => known.1 = claim,
                None => self.claims.push((command, claim)),
            }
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

    /// The checks: those claimed, then the commands no agent claimed that are of a kind Postil
    /// knows for a check ([`is_verification_command`]), each once, by its last call.
    pub(super) fn checks(&self) -> Vec<Check> {
        let runs = || {
            self.calls
                .iter()
                .filter(|call| call.tool == ToolKind::Execute)
        };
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
        let last_run = |command: &str| runs().rfind(|run| run.ran(command));
        let state_of = |run: Option<&Call>| {
            let Some(run) = run else {
                return State::NotSeen;
            };
            if run.status == ToolCallStatus::Failed || run.exit.is_some_and(|code| code != 0) {
                return State::Failed;
            }

            match run.ended_at {
                None => State::Unfinished,
                Some(_) if run.command.as_deref().is_some_and(hides_its_check) => State::Hidden,
                Some(ended) if last_edit.is_some_and(|edit| edit > ended) => State::Stale,
                Some(_) => State::Passed,
            }
        };
        // One that failed on the way: the same check, or a wider one, passed after it.
        let passed_since = |failed: &Call, command: &str| {
            runs().any(|run| {
                run.ended_at > failed.ended_at
                    && matches!(state_of(Some(run)), State::Passed | State::Stale)
                    && run.command.as_deref().is_some_and(|ran| {
                        let ran = spaced(ran);

                        is_verification_command(&ran)
                            && ran
                                .split(' ')
                                .all(|word| command.split(' ').any(|w| w == word))
                    })
            })
        };

        let mut checks: Vec<Check> = self
            .claims
            .iter()
            .map(|(command, claim)| Check {
                command: command.clone(),
                claim: Some(claim.clone()),
                state: state_of(last_run(command)),
            })
            .collect();
        for command in runs().filter_map(|run| run.command.as_deref()).map(spaced) {
            if !is_verification_command(&command)
                || checks.iter().any(|check| check.command == command)
            {
                continue;
            }

            let run = last_run(&command);
            let state = state_of(run);
            if state == State::Failed && run.is_some_and(|run| passed_since(run, &command)) {
                continue;
            }

            checks.push(Check {
                command,
                claim: None,
                state,
            });
        }

        checks
    }
}

/// Whether `command`, a shell's, may succeed though a check in it failed: the check is piped into
/// another command, or followed by one after `;`, `||`, `&` or a line break. After `&&` it is not,
/// nor is one that itself comes last. Read without a shell's full rules: what cannot be told is
/// taken for hidden.
fn hides_its_check(command: &str) -> bool {
    /// Commands that come before a check to set it up.
    const SETUP: [&str; 5] = ["cd", "export", "set", "source", "."];

    let plain = without_quoted(&command.replace("\\\n", " "));
    let plain = plain.trim();
    let pipes_fail = plain.contains("pipefail");
    let mut before = None;
    let mut chars = plain.char_indices().peekable();
    let mut last = ' ';
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|(_, next)| *next);
        let splits = match c {
            ';' | '\n' => true,
            '&' if next == Some('&') => {
                chars.next();
                false
            }
            // `2>&1` and `&>file` only redirect.
            '&' => !matches!(last, '>' | '<') && next != Some('>'),
            '|' if next == Some('|') => {
                chars.next();
                true
            }
            '|' => !pipes_fail,
            _ => false,
        };
        let rest = plain[at..].trim_start_matches([';', '\n', ' ', '|', '&']);
        if splits && (c == '&' || !rest.is_empty()) {
            before = Some((&plain[..at], rest));
        }

        last = c;
    }

    let Some((before, rest)) = before else {
        return false;
    };
    let before = before.replace(['\n', '|', '&'], ";");
    let works = |segment: &str| {
        let first = segment.split_whitespace().next();
        first.is_some_and(|word| !SETUP.contains(&word))
    };

    is_verification_command(&before)
        || (!is_verification_command(rest) && before.split(';').any(works))
}

/// `command` with what stands in quotes left out: an operator there is no operator.
fn without_quoted(command: &str) -> String {
    let mut quote = None;
    let mut plain = String::new();
    for c in command.chars() {
        match quote {
            Some(open) if open == c => quote = None,
            Some(_) => {}
            None if matches!(c, '\'' | '"') => quote = Some(c),
            None => plain.push(c),
        }
    }

    plain
}

/// Whether `command` may hold a secret, and so is named nowhere.
fn may_hold_secret(command: &str) -> bool {
    contains_sensitive_token(command) || redact::tokens(command) != command
}

/// Why `checks` do not show that the work holds, in words that follow "Left for you: "; `None`
/// when one ran to its end, none failed, and the log bears out each that an agent claims.
pub(super) fn unproven(checks: &[Check]) -> Option<String> {
    let failed = |check: &&Check| {
        check.state == State::Failed
            || (check.state == State::NotSeen && check.claim == Some(Claimed::Failed))
    };
    let unseen = |check: &&Check| {
        let shown = matches!(check.state, State::Passed | State::Stale);
        check.claim.is_some() && !shown
    };
    if let Some(check) = checks
        .iter()
        .find(failed)
        .or_else(|| checks.iter().find(unseen))
    {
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
