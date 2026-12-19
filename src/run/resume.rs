//! Reopening a thread's ACP session once its agent's process ended (docs/design.md,
//! "Follow-ups").
//!
//! A follow-up goes on in the same conversation in one of three ways, tried in order:
//!
//! 1. The thread's kept agent ran the followed run and still runs: the follow-up is its next
//!    prompt ([`super::Conversation::Kept`]).
//! 2. No agent runs for it (Postil restarted, the window let the agent go, the agent exited),
//!    but the thread keeps the session that ran the followed run ([`Thread::session`]), opened
//!    under what this follow-up would open one under: the same agent, command and model, in
//!    the same worktree, with team memory and the sandbox as they were. A new process of that
//!    agent reopens it, with `session/resume`, else `session/load`
//!    ([`crate::acp::Agent`]'s `reopen_session`), and the follow-up is its next prompt
//!    ([`super::Conversation::Reopen`]).
//! 3. Otherwise, or when the session cannot be reopened after all, a fresh agent is told the
//!    thread so far, and the run's dialog says why the earlier conversation was not reopened.
//!
//! Only the session of a run that wrote the thread's work is kept: a run of notes, a
//! follow-up, and a pipeline's implementer. A reviewer, a judge, a planner, an analysis and a
//! memory draft each start fresh, and are never reopened: a reviewer's conversation is not the
//! author's, and a follow-up asks for work.

use std::sync::Arc;

use crate::acp::{Agent, Opened, Reopened};
use crate::agents::AgentChoice;
use crate::error::Result;
use crate::lane::StageKind;
use crate::notes::Prompt;
use crate::run::Runner;
use crate::run::log::{Entry, Run, Status, read_header, run_number, run_numbers};
use crate::run::pipeline::PipelineRun;
use crate::run::slots::Pending;
use crate::settings::TeamMemory;
use crate::thread::{self, AgentSession, Mode, Thread};

/// A session a follow-up reopens, and the prompt a fresh agent gets in its place when it
/// cannot be reopened (the follow-up's own words go to the reopened one).
#[derive(Debug)]
pub(super) struct ReopenFrom {
    pub(super) session: AgentSession,
    pub(super) fresh: Prompt,
}

/// What a new session would be opened under, to compare with a kept one's.
#[derive(Debug)]
pub(super) struct OpenedUnder<'a> {
    pub(super) choice: &'a AgentChoice,
    pub(super) cwd: &'a std::path::Path,
    /// Whether the agent is asked with team memory's MCP server, whether or not it takes it.
    pub(super) mcp: bool,
    pub(super) sandboxed: bool,
}

/// Why `session` may not be reopened by an agent opened under `now`, or `None` when it may.
/// Each part is a trust boundary or a promise the conversation was made under: another agent
/// or model is not the one that wrote it, another worktree is not the one it saw, and a
/// session reopened with team memory or out of the sandbox it ran in would get what it was
/// not given.
pub(super) fn mismatch(session: &AgentSession, now: &OpenedUnder<'_>) -> Option<&'static str> {
    if session.agent != now.choice.name || session.command != now.choice.command {
        Some("the agent in the settings changed")
    } else if session.model != now.choice.model {
        Some("the model in the settings changed")
    } else if session.cwd != now.cwd {
        Some("the thread's worktree moved")
    } else if session.mcp != now.mcp {
        Some("team memory changed")
    } else if session.sandboxed != now.sandboxed {
        Some("the sandbox changed")
    } else {
        None
    }
}

/// The id of `agent`'s session, when the agent offers a way to reopen it: `session/resume` or
/// `session/load`.
pub(super) fn reopenable(agent: &Agent) -> Option<String> {
    let capabilities = agent.session_capabilities();
    (capabilities.resume || capabilities.load).then(|| agent.session_id().to_owned())
}

/// Whether a follow-up of `followed` may go on in a reopened session at all: not when
/// `followed` was told to change nothing (a stage that only read, in a thread that works), and
/// not when a stage of `pipeline`, the thread's when it is a pipeline's, ran after `followed`,
/// one of its stages: the follow-up then goes to a fresh agent told the whole pipeline, never to
/// `followed`'s session, which knows nothing of what those stages did.
pub(super) fn may_reopen(
    told_to_change_nothing: bool,
    pipeline: Option<&PipelineRun>,
    followed: &str,
) -> bool {
    !told_to_change_nothing && !stage_ran_after(pipeline, followed)
}

/// Whether a stage of `pipeline` ran after `followed`, one of its stages ([`may_reopen`]).
fn stage_ran_after(pipeline: Option<&PipelineRun>, followed: &str) -> bool {
    let Some(pipeline) = pipeline else {
        return false;
    };
    let last_stage = pipeline
        .stages
        .iter()
        .rev()
        .find_map(|stage| stage.run_id.as_deref());
    pipeline.run_ids().any(|id| id == followed) && last_stage != Some(followed)
}

/// Whether run `id`, in a thread with `pipeline`, is one that wrote the thread's work as far as
/// the pipeline goes: a thread without one, a follow-up of it, or its implementer, never another
/// stage.
pub(super) fn authors_in(pipeline: Option<&PipelineRun>, id: &str) -> bool {
    let Some(pipeline) = pipeline else {
        return true;
    };
    if !pipeline.run_ids().any(|stage| stage == id) {
        // A follow-up in the pipeline's thread.
        return true;
    }
    pipeline
        .stages
        .iter()
        .any(|stage| stage.run_id.as_deref() == Some(id) && stage.kind == StageKind::Implement)
}

/// The notice a run whose session could not be reopened shows, quietly: its prompt went to a
/// new agent, with the thread so far.
pub(super) fn not_reopened(agent: &str, why: &str) -> String {
    format!(
        "Sent to a new {agent} with the thread so far: the earlier conversation could not be \
         reopened ({why})."
    )
}

impl Pending {
    /// Gives up reopening the session `pending` names when it was opened under other conditions
    /// than its agent now starts under: `mcp`, whether the agent gets team memory, is known only
    /// on the start thread.
    pub(super) fn check_reopen(&mut self, mcp: bool) {
        let Some(from) = self.reopen.take() else {
            return;
        };
        let under = OpenedUnder {
            choice: &self.agent,
            cwd: &self.thread.path,
            mcp,
            sandboxed: self.untrusted_checkout,
        };
        match mismatch(&from.session, &under) {
            None => self.reopen = Some(from),
            Some(why) => self.fall_back(*from, why),
        }
    }

    /// Gives up reopening the session `pending` names when `opened` is a new session the agent
    /// opened in its place ([`Reopened::Refused`]).
    pub(super) fn settle_reopen(&mut self, opened: &Result<Opened>) {
        if let Ok(Opened {
            reopened: Reopened::Refused(why),
            ..
        }) = opened
            && let Some(from) = self.reopen.take()
        {
            self.fall_back(*from, why);
        }
    }

    /// Gives up reopening the session `from` names, for the reason `why`: the run's prompt
    /// becomes the one a fresh agent is told the thread with, and its dialog says why.
    pub(super) fn fall_back(&mut self, from: ReopenFrom, why: &str) {
        self.prompt = from.fresh;
        let notice = not_reopened(&self.agent.name, why);
        self.run.record(Entry::SessionNotice { notice });
    }
}

impl Runner {
    /// Whether a review of a run of `thread` started after run `since`, the last run of the
    /// session a follow-up reopens: its judge may have changed files the session remembers
    /// otherwise, as [`super::REVIEWED_SINCE`] says. A parked author knows this from its slot;
    /// a reopened session, whose author may have been let go or Postil restarted, from the
    /// run logs. A log that cannot be read is passed over.
    pub(super) fn reviewed_since(&self, thread: &[Arc<Run>], since: &str) -> bool {
        let Some(number) = run_number(since) else {
            return false;
        };
        let ids: Vec<String> = thread
            .iter()
            .map(|run| run.state().header.id.clone())
            .collect();
        let dir = self.repo.runs_dir();
        let Ok(mut numbers) = run_numbers(&dir) else {
            return false;
        };
        // Newest first: a review is most likely just before the follow-up.
        numbers.sort_unstable_by(|a, b| b.cmp(a));
        numbers
            .into_iter()
            .take_while(|newer| *newer > number)
            .any(|newer| {
                read_header(&dir.join(format!("R{newer}.jsonl")))
                    .ok()
                    .and_then(|header| header.review)
                    .is_some_and(|stage| ids.contains(&stage.of))
            })
    }

    /// The session of `record`, a thread whose kept agent is gone, that a follow-up of
    /// `followed` by `choice` with team memory `memory` reopens (tier 2, module docs), if any:
    /// the session ran `followed`, which ended (a run that failed may have broken it), and was
    /// opened as a new one would be now ([`mismatch`]; whether team memory is given is read as
    /// the start will, which checks it again). The caller asks [`may_reopen`] too.
    pub(super) fn session_to_reopen(
        &self,
        record: &Thread,
        followed: &Run,
        choice: &AgentChoice,
        memory: TeamMemory,
    ) -> Option<AgentSession> {
        let session = record.session.as_ref()?;
        let followed_id = {
            let state = followed.state();
            if state.status() != Status::Ended {
                return None;
            }
            state.header.id.clone()
        };
        if session.run != followed_id {
            return None;
        }
        let mcp = match memory {
            TeamMemory::Off => false,
            TeamMemory::On | TeamMemory::Auto => self.memory.is_ready(),
        };
        let now = OpenedUnder {
            choice,
            cwd: &record.path,
            mcp,
            sandboxed: self.is_pr_thread(record),
        };
        mismatch(session, &now).is_none().then(|| session.clone())
    }

    /// Whether the session `run`'s agent runs in, in `thread`, is the one a follow-up of `run`
    /// reopens: a run of notes or a follow-up, never a review stage, an analysis, a memory
    /// draft or a planning turn, and in a pipeline only its implementer's. A run that only
    /// reads keeps its session in a thread that only reads, whose runs all do.
    fn keeps_session(&self, thread: &Thread, run: &Run) -> bool {
        let (id, author) = {
            let state = run.state();
            let header = &state.header;
            let author = header.review.is_none()
                && header.analysis.is_none()
                && header.remember.is_none()
                && header.plan.is_none()
                && (thread.mode == Mode::Read || !header.read_only);
            (header.id.clone(), author)
        };
        author && authors_in(self.pipeline_or_on_disk(&thread.id).as_ref(), &id)
    }

    /// Keeps session `session`, which runs `run` in `thread`, for a later follow-up of `run` to
    /// reopen, when it is one to keep ([`Runner::keeps_session`]); `under` is what it was
    /// opened under. `session` is `None` for an agent that offers no way to reopen one
    /// ([`reopenable`]). A record that cannot be written keeps the session it had: the
    /// follow-up then starts fresh. Reads the pipelines and takes `threads.lock`, so it is
    /// never called under the slots or a run's state.
    pub(super) fn keep_session(
        &self,
        thread: &Thread,
        run: &Run,
        session: Option<String>,
        under: &OpenedUnder<'_>,
    ) {
        let Some(session) = session else {
            return;
        };
        if !self.keeps_session(thread, run) {
            return;
        }
        let session = AgentSession {
            id: session,
            run: run.state().header.id.clone(),
            agent: under.choice.name.clone(),
            command: under.choice.command.clone(),
            model: under.choice.model.clone(),
            cwd: under.cwd.to_owned(),
            mcp: under.mcp,
            sandboxed: under.sandboxed,
        };
        drop(thread::update(&self.repo, &thread.id, |stored| {
            stored.session = Some(session);
        }));
    }

    /// Records that kept session `session` runs `run` in `thread`, a follow-up of the kept
    /// agent, so a follow-up of `run` reopens it, when it is the session the thread keeps and
    /// `run` is one to keep it for. What it was opened under stays as recorded, since the same
    /// process goes on. Only a follow-up goes on in a kept agent: a memory draft and a review
    /// run on agents of their own beside it.
    pub(super) fn session_runs(&self, thread: &Thread, run: &Run, session: &str) {
        if !self.keeps_session(thread, run) {
            return;
        }
        let id = run.state().header.id.clone();
        drop(thread::update(&self.repo, &thread.id, |stored| {
            if let Some(kept) = stored.session.as_mut().filter(|kept| kept.id == session) {
                kept.run = id;
            }
        }));
    }

    /// Forgets session `session` as `thread`'s once it could not be reopened: the new
    /// agent's session, when it offers a way to reopen one, is kept in its place, and no
    /// follow-up tries the old one again.
    pub(super) fn forget_session(&self, thread: &Thread, session: &str) {
        drop(thread::update(&self.repo, &thread.id, |stored| {
            if stored
                .session
                .as_ref()
                .is_some_and(|kept| kept.id == session)
            {
                stored.session = None;
            }
        }));
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn session() -> AgentSession {
        AgentSession {
            id: "S1".to_owned(),
            run: "R1".to_owned(),
            agent: "Claude".to_owned(),
            command: "claude-agent-acp".to_owned(),
            model: Some("opus".to_owned()),
            cwd: PathBuf::from("/w/r1"),
            mcp: true,
            sandboxed: false,
        }
    }

    /// A session is reopened only under everything it was opened under; each difference is a
    /// reason of its own.
    #[test]
    fn a_session_is_reopened_only_under_what_it_was_opened_under() {
        let choice = AgentChoice {
            name: "Claude".to_owned(),
            command: "claude-agent-acp".to_owned(),
            model: Some("opus".to_owned()),
        };
        let cwd = Path::new("/w/r1");
        let same = OpenedUnder {
            choice: &choice,
            cwd,
            mcp: true,
            sandboxed: false,
        };
        assert_eq!(mismatch(&session(), &same), None);
        let named = AgentChoice {
            name: "Grok".to_owned(),
            ..choice.clone()
        };
        let command = AgentChoice {
            command: "claude-agent-acp --beta".to_owned(),
            ..choice.clone()
        };
        let model = AgentChoice {
            model: None,
            ..choice.clone()
        };
        for (under, why) in [
            (
                OpenedUnder {
                    choice: &named,
                    ..same
                },
                "the agent in the settings changed",
            ),
            (
                OpenedUnder {
                    choice: &command,
                    ..same
                },
                "the agent in the settings changed",
            ),
            (
                OpenedUnder {
                    choice: &model,
                    ..same
                },
                "the model in the settings changed",
            ),
            (
                OpenedUnder {
                    cwd: Path::new("/w/r2"),
                    ..same
                },
                "the thread's worktree moved",
            ),
            (OpenedUnder { mcp: false, ..same }, "team memory changed"),
            (
                OpenedUnder {
                    sandboxed: true,
                    ..same
                },
                "the sandbox changed",
            ),
        ] {
            assert_eq!(mismatch(&session(), &under), Some(why), "{under:?}");
        }
    }
}
