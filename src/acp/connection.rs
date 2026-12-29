//! A running agent: its process, the threads around its pipes, and the requests in flight.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::value::RawValue;

use crate::acp::wire::{
    self, AskingMode, AvailableCommand, CancelParams, CancelRequestParams, ClientCapabilities,
    CloseSessionParams, ContentBlock, ElicitationCapabilities, ElicitationParams, ElicitationReply,
    Empty, FsCapabilities, Incoming, InitializeParams, InitializeResult, McpServer, ModeSetter,
    ModelConfig, ModelOption, NewSessionParams, NewSessionResult, Notification, Outcome,
    PermissionOption, PermissionOutcome, PermissionParams, PermissionResult, PromptParams,
    PromptResult, PromptUsage, ReopenSessionParams, ReopenSessionResult, Request, Response,
    RpcError, SessionCapabilities, SessionUpdate, SetConfigOptionParams, SetConfigOptionResult,
    SetModeParams, StopReason, ToolCallUpdate, UpdateParams, UsageCost,
};
use crate::acp::{grok, opencode};
use crate::agents::{self, AgentChoice};
use crate::child;
use crate::effort::{EffortChoice, EffortOffer, EffortRan, EffortWord};
use crate::error::{Error, Result, error_chain};
use crate::sync::lock;

/// How much of the agent's standard error is kept, from the end: enough for the last few
/// lines of a crash or a sign-in hint, which is what an error message shows. Arbitrary.
const STDERR_TAIL: usize = 4096;

/// How long the reader waits, once the agent's standard output closed, for standard error to
/// close too, so the error message holds the agent's last words. A grandchild that keeps
/// the pipe open would otherwise hold the reader forever. Arbitrary: a process that exits
/// closes both pipes within microseconds.
const STDERR_GRACE: Duration = Duration::from_secs(1);

/// The longest line of the agent's output that is read, in bytes, newline included; a longer
/// one is skipped and reported, so an agent that never ends a line cannot grow the app's
/// memory without bound. Arbitrary: far above a message that carries a source file's whole
/// diff, before and after. Tests use a smaller one, to cross it cheaply; the logic does not
/// depend on the value.
const LINE_LIMIT: usize = if cfg!(test) { 1 << 20 } else { 64 << 20 };

/// What starts an agent.
#[derive(Debug)]
pub(crate) struct Launch<'a> {
    /// The agent's command: a program and its arguments, split on whitespace
    /// (`settings.rs` refuses quotes).
    pub(crate) command: &'a str,
    /// The repository root, the session's working directory. Absolute.
    pub(crate) cwd: &'a Path,
    /// Where the program, and the programs it starts (`npx` runs `node`), are looked for.
    pub(crate) search_path: &'a OsStr,
    /// The MCP servers the session gets (`session/new`): hippius-mem, or none.
    pub(crate) mcp_servers: &'a [McpServer],
    /// How long each start-up request (`initialize`, `session/new`, and
    /// `session/set_config_option` when a model is set) may take.
    pub(crate) timeout: Duration,
    /// OS-level Seatbelt sandbox mode (`UntrustedWorktree` for untrusted threads, `ReadOnly` for
    /// background Hub issue evaluation and an issue's planning stages). Any sandboxed mode also
    /// sets `CLAUDE_CODE_SAFE_MODE=1` so the agent CLI skips project hooks, `.mcp.json` servers,
    /// and auto-loaded repo instructions inside the checkout. Where it wraps Claude, Claude
    /// Code's own sandbox, which cannot start inside this one, is turned off
    /// ([`crate::sandbox::wraps_claude`]).
    pub(crate) sandbox: crate::sandbox::SandboxMode,
    /// The branch of the thread the agent works on, the one an agent in the sandbox may move.
    pub(crate) branch: Option<&'a str>,
    /// Whether the run only reads: an agent that would reach the web on its own is started
    /// without it ([`agents::launch_args`]).
    pub(crate) read_only: bool,
}

/// What the agent reports, in the order it reported it. Delivered on the agent's reader
/// thread.
#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub(crate) enum Event {
    /// The session changed: a message, a thought, a tool call, the plan.
    Update(SessionUpdate),
    /// The agent asks to run a tool call; answer with [`Agent::answer_permission`].
    Permission(PermissionRequest),
    /// The agent asks the engineer a question; answer with [`Agent::answer_question`].
    Question(QuestionRequest),
    /// The agent withdrew the open request `number` (`$/cancel_request`): it is closed, and
    /// answered as a cancel, which ACP asks for all the same.
    Withdrawn { number: usize },
    /// The turn started by [`Agent::prompt`] ended.
    TurnEnded(TurnEnd),
    /// A message that could not be read; the text says what was wrong. The agent goes on.
    Unreadable(String),
    /// The agent's process ended, with the end of what it wrote to standard error. Nothing
    /// follows, and every call fails from now on.
    Exited {
        /// The last [`STDERR_TAIL`] bytes of standard error, lossily decoded.
        stderr: String,
    },
}

/// A permission request: the tool call the agent wants to make and the answers it offers.
#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(crate) struct PermissionRequest {
    /// The request's number: 0 for the agent's first, counting on across turns. The agent's
    /// own request id stays inside [`Agent`], which keeps the only table of open requests.
    pub(crate) number: usize,
    pub(crate) tool_call: ToolCallUpdate,
    pub(crate) options: Vec<PermissionOption>,
}

/// A question: the agent's message and its form. The number counts with the permission
/// requests (`acp`, "Permission requests").
#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(crate) struct QuestionRequest {
    pub(crate) number: usize,
    pub(crate) message: String,
    /// A JSON Schema object whose properties are the form's fields, as the agent sent it.
    pub(crate) schema: Value,
    /// The tool call the question belongs to, when the agent says.
    pub(crate) tool_call: Option<String>,
}

/// How a turn ended.
#[derive(Debug)]
#[cfg_attr(test, derive(PartialEq))]
pub(crate) enum TurnEnd {
    Stopped {
        reason: StopReason,
        usage: Option<PromptUsage>,
        cost: Option<UsageCost>,
    },
    /// The agent answered the prompt with an error, or with a reply the app cannot read.
    Failed(String),
}

impl TurnEnd {
    /// The end of a turn the app cancelled, with no usage known.
    const CANCELLED: Self = Self::Stopped {
        reason: StopReason::Cancelled,
        usage: None,
        cost: None,
    };

    /// How the turn whose prompt was answered with `result` or `error` ended; `cancelling` when
    /// the app had asked to cancel it.
    fn of_reply(result: Option<&RawValue>, error: Option<RpcError>, cancelling: bool) -> Self {
        match error {
            // Cancelled as asked, though ACP wants `stopReason: cancelled` and some agents
            // answer a cancelled prompt with an error ("Request cancelled"): a stop, not a
            // failure that would drop the kept agent.
            Some(_) if cancelling => Self::CANCELLED,
            Some(error) => Self::Failed(
                Error::AgentRefused {
                    step: "session/prompt",
                    code: error.code,
                    message: error.message,
                }
                .to_string(),
            ),
            None => match read::<PromptResult>(result) {
                Ok(result) => Self::Stopped {
                    reason: result.stop_reason,
                    usage: result.token_usage(),
                    cost: result.turn_cost(),
                },
                Err(error) => Self::Failed(format!("unreadable reply to the prompt: {error}")),
            },
        }
    }
}

/// An agent whose process runs and whose session is not open yet. Opening the session can
/// take minutes (an agent waiting for a browser sign-in never answers), so it is a step of
/// its own, which a [`Stopper`] can cut short from another thread.
#[derive(Debug)]
pub(crate) struct Starting {
    process: Process,
    cwd: PathBuf,
    mcp_servers: Vec<McpServer>,
    /// The `_meta` of its session, for Claude in Postil's sandbox ([`wire::claude_unsandboxed`]).
    meta: Option<Value>,
    timeout: Duration,
    /// Whether the run only reads: the permission mode its session is set to says so
    /// ([`wire::asking_mode`]).
    read_only: bool,
    /// Grok's store of sessions (`$GROK_HOME/sessions`, `~/.grok/sessions` by default), where
    /// the empty session of a regate is deleted ([`Starting::regate_grok`]); `None` with no home
    /// to find it in.
    grok_sessions: Option<PathBuf>,
}

/// An agent whose session [`Starting::open_session`] opened.
#[derive(Debug)]
pub(crate) struct Opened {
    pub(crate) agent: Agent,
    /// Why the session has none of the MCP servers the launch named: the agent refused
    /// `session/new` with them, and took it without. `None` when it took them, or when none
    /// were named.
    pub(crate) servers_refused: Option<String>,
    /// Whether the session is a new one or one reopened ([`Starting::reopen_session`]).
    pub(crate) reopened: Reopened,
}

/// How [`Starting::open_session`] or [`Starting::reopen_session`] opened the session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Reopened {
    /// A new session, as asked.
    New,
    /// The session asked for, reopened with `session/resume`.
    Resumed,
    /// The session asked for, reopened with `session/load`.
    Loaded,
    /// The session asked for could not be reopened, for the reason given: a new one was
    /// opened in its place.
    Refused(String),
}

/// The longest Grok's remote settings are waited for after a `session/new`, as it takes its
/// sessions out of Auto permission mode when they arrive ([`Process::await_settings`]). Grok
/// read them in 0.2 to 0.4 s on 2026-12-20; arbitrary beyond that, and shorter in tests, whose
/// fake Grok sends them at once.
const GROK_SETTINGS_LIMIT: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(10)
};

/// The longest the agent's reply to a session's effort is waited for: past it the process is
/// replaced ([`Error::EffortNotSet`]), so a start waits this long for an effort, not its whole
/// timeout. Arbitrary: every agent probed on 2026-12-23 answered within a second; shorter in
/// tests, whose fake agent answers at once or never.
const EFFORT_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    Duration::from_secs(30)
};

/// How long an agent that reopened a session with `session/load` must have sent no session
/// update before the session counts as replayed: Antigravity sends some of its replay after
/// its reply (probed 2026-12-18), and an update that came once a prompt was sent would show
/// as the new turn's. Arbitrary: replayed updates come back to back. Longer in tests, whose fake
/// agent sends some 350 ms apart, and later than that on a busy machine.
const REPLAY_QUIET: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_millis(200)
};

/// The longest a replay is waited out ([`REPLAY_QUIET`]), so an agent that never stops
/// sending updates between turns still gets its prompt. Arbitrary.
const REPLAY_LIMIT: Duration = Duration::from_secs(3);

/// Kills an agent's process group from another thread, while its process is not reaped yet.
/// A starting agent's [`Starting::open_session`] then fails with [`Error::AgentExited`]; the
/// writer uses one to end an agent it can no longer write to. Stopping an agent whose process
/// was reaped does nothing.
#[derive(Debug)]
pub(crate) struct Stopper {
    group: Arc<Mutex<Option<u32>>>,
}

impl Stopper {
    pub(crate) fn stop(&self) {
        // Signalled under the lock that [`Process`]'s drop takes before it reaps the process,
        // so the group id cannot have been reused by then.
        if let Some(leader) = *lock(&self.group) {
            child::kill_group(leader);
        }
    }
}

/// What a session is set to as it opens, before any prompt.
#[derive(Debug, Clone, Default)]
pub(crate) struct SessionAsk<'a> {
    /// The model; `None` for the agent's own default.
    pub(crate) model: Option<&'a str>,
    /// The effort, set after the model, whose levels it is one of.
    pub(crate) effort: EffortChoice,
    /// For a session reopened, the level it ran at. A job's word is a step from the model's
    /// default, and a reopened session may report the level it was left at as its current one:
    /// a step from there would be a second one.
    pub(crate) ran_at: Option<&'a str>,
}

impl<'a> SessionAsk<'a> {
    /// What a new session of `choice` is set to.
    pub(crate) fn of(choice: &'a AgentChoice) -> Self {
        Self {
            model: choice.model.as_deref(),
            effort: choice.effort.clone(),
            ran_at: None,
        }
    }
}

/// What a session was set to as it opened.
#[derive(Debug)]
struct SessionSettings {
    /// The model in effect: the one asked for, or the one the agent reported in
    /// `session/new`, when it sent one.
    model: Option<String>,
    /// The agent's model select, when it has one.
    models: Option<ModelConfig>,
    /// The effort select of the model in effect, when it has one.
    offer: Option<EffortOffer>,
    /// The effort in effect.
    effort: EffortRan,
}

/// A running agent with one session open in the repository.
///
/// Dropping it kills the agent's process group. Events can still arrive after the drop
/// returns: one being delivered, and one whose check that the agent was not dropped came just
/// before the drop. Their receiver tells them apart (a run keeps a generation for it).
#[derive(Debug)]
pub(crate) struct Agent {
    process: Process,
    session: String,
    /// What the session was set to as it opened. Boxed: an `Agent` is held by value in the
    /// slot enum of `run/slots.rs`, whose variants clippy wants within 200 bytes of each other.
    settings: Box<SessionSettings>,
    /// The session methods the agent advertised in `initialize`.
    session_capabilities: SessionCapabilities,
}

impl Agent {
    /// Starts the agent's process. Its session is opened by [`Starting::open_session`].
    ///
    /// `on_event` receives every [`Event`] from the moment the process starts, through
    /// `initialize` and `session/new` ([`Event::Unreadable`], [`Event::Exited`]; a session
    /// update outside a turn is dropped), on the agent's reader thread, so it must not block
    /// for long: the agent's messages wait behind it.
    ///
    /// # Errors
    ///
    /// [`Error::AgentNotFound`] or [`Error::StartAgent`] when the process cannot be started.
    pub(crate) fn spawn(
        launch: &Launch<'_>,
        on_event: impl FnMut(Event) + Send + 'static,
    ) -> Result<Starting> {
        // Before the agent is started, not once it has been: no session could be opened.
        cwd_text(launch.cwd)?;

        let mut words = launch.command.split_whitespace();
        let program = words.next().unwrap_or_default();
        let args: Vec<&str> = words.collect();
        let meta = crate::sandbox::wraps_claude(program, &args, launch.sandbox)
            .then(wire::claude_unsandboxed);

        Ok(Starting {
            process: Process::spawn(launch, on_event)?,
            cwd: launch.cwd.to_owned(),
            mcp_servers: launch.mcp_servers.to_vec(),
            meta,
            timeout: launch.timeout,
            read_only: launch.read_only,
            grok_sessions: grok::sessions_dir(),
        })
    }
}

/// `cwd` as the text ACP carries it in.
fn cwd_text(cwd: &Path) -> Result<&str> {
    cwd.to_str().ok_or_else(|| {
        Error::AgentProtocol(format!(
            "the repository path {} is not UTF-8, which ACP cannot carry",
            cwd.display()
        ))
    })
}

impl Starting {
    /// Has the empty session of a regate deleted from the Grok store in `sessions` instead,
    /// for a test's own folder.
    #[cfg(test)]
    pub(crate) fn with_grok_sessions(mut self, sessions: PathBuf) -> Self {
        self.grok_sessions = Some(sessions);
        self
    }

    /// The handle that stops this agent from another thread.
    pub(crate) fn stopper(&self) -> Stopper {
        self.process.stopper()
    }

    /// Introduces the app (`initialize`) and opens a session in the repository
    /// (`session/new`) with the launch's MCP servers, then sets the session to the model `ask`
    /// gives, if any, and to its effort (`session/set_config_option`), so no prompt can reach
    /// the agent before they are set. An effort the agent does not take leaves the session at
    /// its default ([`Agent::effort`]). Blocks until each step is answered, up to the launch's
    /// timeout each. An agent that refuses the servers is asked once more without them
    /// ([`new_session`]).
    ///
    /// The model is checked against the ones the agent offers first: an agent may take an id
    /// it does not know and fall back to another model without a word.
    ///
    /// # Errors
    ///
    /// [`Error::AgentSilent`] when a step is not answered in time (an agent that waits for a
    /// sign-in in a browser does this); [`Error::AgentExited`] when the process ends first,
    /// or is stopped; [`Error::AgentRefused`] when the agent answers with an error (a second
    /// time, when it refused the servers); [`Error::AgentProtocol`] when it speaks another
    /// version or replies in a shape the app cannot read; [`Error::ModelNotChoosable`] when
    /// a model is given and the agent offers no model choice, and [`Error::ModelNotOffered`]
    /// when it does not offer that model; [`Error::EffortNotSet`] when the agent exited or fell
    /// silent as its effort was set, which a new process asked for none is to make good.
    pub(crate) fn open_session(self, ask: &SessionAsk<'_>) -> Result<Opened> {
        let (session_capabilities, grok) = initialize(&self.process, self.timeout)?;
        self.open_new(ask, session_capabilities, grok, Reopened::New)
    }

    /// Introduces the app (`initialize`) and reopens session `session`, one an agent of the
    /// same command opened in the same working directory with the same MCP servers: with
    /// `session/resume` when the agent offers it, which replays nothing, else with
    /// `session/load`, whose replay of the conversation is not passed on (a session update
    /// outside a turn never is, and the replay is waited out, [`REPLAY_QUIET`]). Then sets
    /// what `ask` says as [`Starting::open_session`] does, the model when the reply offers a
    /// model select; a reply that offers none leaves the session on the model it was opened
    /// with, which was `ask`'s.
    ///
    /// When the agent offers neither method, or refuses the one asked (the session is gone
    /// from its store, its id unknown), or its answer cannot be read, a new session is opened
    /// in the same process as [`Starting::open_session`] opens one, and
    /// [`Opened::reopened`] says why.
    ///
    /// # Errors
    ///
    /// As [`Starting::open_session`]: an agent that exits or falls silent while it reopens
    /// the session fails here, as no new session can be asked of it.
    pub(crate) fn reopen_session(self, session: &str, ask: &SessionAsk<'_>) -> Result<Opened> {
        let (capabilities, grok) = initialize(&self.process, self.timeout)?;
        let (method, how) = if capabilities.resume {
            ("session/resume", Reopened::Resumed)
        } else if capabilities.load {
            ("session/load", Reopened::Loaded)
        } else {
            let why = "the agent offers neither session/resume nor session/load".to_owned();
            let ask = &SessionAsk {
                ran_at: None,
                ..ask.clone()
            };

            return self.open_new(ask, capabilities, grok, Reopened::Refused(why));
        };

        let cwd = cwd_text(&self.cwd)?;
        let params = ReopenSessionParams {
            session_id: session,
            cwd,
            mcp_servers: &self.mcp_servers,
            meta: self.meta.as_ref(),
        };

        let reopened = self
            .process
            .call::<_, Option<ReopenSessionResult>>(method, &params, self.timeout)
            .and_then(|reply| {
                let reply = reply.unwrap_or_default();
                if how == Reopened::Loaded {
                    self.process.wait_replay_out();
                }

                let reply = reply.into_session(session);
                // One that offers no model select is on the model it was opened with.
                let settings = match (ask.model, reply.model_config()) {
                    (Some(model), None) => SessionSettings {
                        model: Some(model.to_owned()),
                        ..set_up(
                            &self.process,
                            &reply,
                            &SessionAsk {
                                model: None,
                                ..ask.clone()
                            },
                            self.timeout,
                        )?
                    },
                    _ => set_up(&self.process, &reply, ask, self.timeout)?,
                };

                let asking =
                    set_asking_mode(&self.process, session, &reply, self.read_only, self.timeout)?;

                Ok((settings, asking))
            });

        let (settings, asking) = match reopened {
            Ok(reopened) => reopened,
            Err(
                error @ (Error::AgentExited { .. }
                | Error::AgentSilent { .. }
                | Error::EffortNotSet { .. }),
            ) => {
                return Err(error);
            }
            Err(error) => {
                let why = format!("{method} failed: {error}");
                // A new session steps from the model's default, not from the old one's level.
                let ask = &SessionAsk {
                    ran_at: None,
                    ..ask.clone()
                };

                return self.open_new(ask, capabilities, grok, Reopened::Refused(why));
            }
        };

        self.process.guard(session, asking);
        if grok {
            self.regate_grok(cwd, session, capabilities)?;
        }

        let agent = Agent {
            process: self.process,
            session: session.to_owned(),
            settings: Box::new(settings),
            session_capabilities: capabilities,
        };

        Ok(Opened {
            agent,
            servers_refused: None,
            reopened: how,
        })
    }

    /// Opens a new session (`session/new`) on an agent `initialize` answered with
    /// `session_capabilities`, and sets what `ask` says; `reopened` says why it is a new one.
    /// Grok's (`grok`) is not handed on before its remote settings took it out of Auto mode
    /// ([`Process::await_settings`]): a first prompt sent sooner could have its tool calls
    /// decided by Grok's classifier, unseen by Postil's gates.
    fn open_new(
        self,
        ask: &SessionAsk<'_>,
        session_capabilities: SessionCapabilities,
        grok: bool,
        reopened: Reopened,
    ) -> Result<Opened> {
        let process = self.process;
        let settings_before = process.state().settings_updates;
        let cwd = cwd_text(&self.cwd)?;

        let NewSession {
            reply,
            servers_refused,
        } = new_session(
            &process,
            cwd,
            &self.mcp_servers,
            self.meta.as_ref(),
            self.timeout,
        )?;

        let settings = set_up(&process, &reply, ask, self.timeout)?;

        let asking = set_asking_mode(
            &process,
            &reply.session_id,
            &reply,
            self.read_only,
            self.timeout,
        )?;
        process.guard(&reply.session_id, asking);

        if grok {
            process.await_settings(settings_before, GROK_SETTINGS_LIMIT)?;
        }

        let agent = Agent {
            process,
            session: reply.session_id,
            settings: Box::new(settings),
            session_capabilities,
        };

        Ok(Opened {
            agent,
            servers_refused,
            reopened,
        })
    }
}

impl Starting {
    /// Takes a session Grok reopened out of Auto permission mode. Grok (1.0.116) seeds Auto
    /// from the engineer's own settings (a Claude `defaultMode` of `"auto"` is enough) in
    /// every session it opens, and reads `GROK_AUTO_PERMISSION_MODE=false`
    /// ([`Process::spawn`]) only when its remote settings arrive, which a `session/new` asks
    /// for and a `session/resume` or `session/load` does not: then it moves every session of
    /// the process in Auto to ask mode, and tells `_x.ai/settings/update`. A reopened session
    /// therefore stayed in Auto, and its classifier, not Postil's gates, decided each tool call
    /// of a follow-up (issue #304; checked 2026-12-20 with a plain ACP client and Grok's debug
    /// log: "auto permission mode seeded", with no "Turned Auto off" after a resume).
    ///
    /// So a second session is opened beside it, with no MCP servers, and closed when the
    /// agent offers `session/close`, and its settings are waited for
    /// ([`Process::await_settings`]). Then that second session, which Grok keeps in its store
    /// (about 32 KB in `~/.grok/sessions` each time, issue #316), is deleted: with
    /// `session/delete` when Grok offers it (1.0.116 does not), else from the store itself
    /// once Grok closed it, only while it is still empty and only by the id Grok gave it
    /// ([`grok`]); never when that id is `session`'s, the reopened one.
    ///
    /// # Errors
    ///
    /// As [`Process::call`] when Grok refuses the second session, and as
    /// [`Process::await_settings`] when its settings never come (offline, or remote settings
    /// turned off): the reopened session would still be in Auto, so the start fails rather
    /// than run with Postil's gates blind.
    fn regate_grok(
        &self,
        cwd: &str,
        session: &str,
        capabilities: SessionCapabilities,
    ) -> Result<()> {
        let before = self.process.state().settings_updates;
        let params = NewSessionParams {
            cwd,
            mcp_servers: &[],
            meta: None,
        };
        let reply =
            self.process
                .call::<_, NewSessionResult>("session/new", &params, self.timeout)?;
        let params = CloseSessionParams {
            session_id: &reply.session_id,
        };
        let closed = capabilities.close
            && self
                .process
                .call::<_, Option<Value>>("session/close", &params, self.timeout)
                .is_ok();

        self.process.await_settings(before, GROK_SETTINGS_LIMIT)?;

        // Once the regate is done: the second session served only it, and holds no prompt. An
        // id that is the reopened session's own is never deleted, and a session Grok still
        // holds open is not taken from under it in the store.
        if reply.session_id == session {
            return Ok(());
        }

        let deleted = capabilities.delete
            && self
                .process
                .call::<_, Option<Value>>("session/delete", &params, self.timeout)
                .is_ok();
        if !deleted
            && closed
            && let Some(sessions) = &self.grok_sessions
        {
            drop(grok::remove_empty_session(sessions, &reply.session_id));
        }

        Ok(())
    }
}

/// Sets session `session`, which `reply` opened, to the permission mode in which its agent
/// asks before it changes anything ([`wire::asking_mode`]), so that Postil's gates answer each
/// such tool call: an agent left in a mode of the engineer's own (Claude's `auto` or
/// `bypassPermissions`, Codex's `full-access`) decides them itself and never asks (issue
/// #305). The mode select of its `configOptions` is set where it has one, else its `modes`
/// with `session/set_mode`, as an adapter older than `configOptions` offers them. Nothing is
/// sent when the session is in that mode already. Returns the mode the session is now kept in
/// ([`Process::guard`]), `None` when it offers none Postil knows.
///
/// # Errors
///
/// As [`Process::call`]: an agent that refuses the mode it offered fails the start, rather
/// than run with its gates open; so does [`Error::AgentProtocol`] when its reply says the
/// session is on another mode.
fn set_asking_mode(
    process: &Process,
    session: &str,
    reply: &NewSessionResult,
    read_only: bool,
    timeout: Duration,
) -> Result<Option<AskingMode>> {
    let Some(mut asking) =
        wire::asking_mode(&reply.config_options, reply.modes.as_ref(), read_only)
    else {
        return Ok(None);
    };
    if !asking.drifted() {
        return Ok(Some(asking));
    }

    let value = asking.wanted;
    match &asking.setter {
        ModeSetter::Config(config_id) => {
            let params = SetConfigOptionParams {
                session_id: session,
                config_id,
                value,
            };
            let reply: SetConfigOptionResult =
                process.call("session/set_config_option", &params, timeout)?;
            if let Some(problem) = mode_refused(&reply.config_options, value) {
                return Err(Error::AgentProtocol(problem));
            }
        }
        ModeSetter::SetMode => {
            let params = SetModeParams {
                session_id: session,
                mode_id: value,
            };
            // Its reply holds nothing: the mode is taken as set, and a later
            // `current_mode_update` that says otherwise is put back (`Reader::mode_reported`).
            process.call::<_, Option<Value>>("session/set_mode", &params, timeout)?;
        }
    }

    asking.current = Some(value.to_owned());

    Ok(Some(asking))
}

/// Why a reply to `session/set_config_option` that set the mode to `wanted`, whose
/// `configOptions` are `options`, leaves the agent deciding its own tool calls: its mode
/// select is on another mode. `None` when it is on `wanted`, or the reply does not say.
/// Claude's adapter answers with the mode Claude Code says is in effect, which need not be the
/// one asked for (claude-agent-acp 0.118.1, `SessionModes::namedMode`).
fn mode_refused(options: &[Value], wanted: &str) -> Option<String> {
    match wire::mode_config(options).and_then(|(_, current, _)| current) {
        Some(current) if current != wanted => Some(format!(
            "its permission mode is {current} after Postil set it to {wanted}, so it would \
             decide its own tool calls and Postil's gates would see none of them"
        )),
        _ => None,
    }
}

/// Introduces the app (`initialize`) and returns the session methods the agent offers, and
/// whether it is Grok's ([`InitializeResult::grok`]).
///
/// # Errors
///
/// As [`Process::call`], and [`Error::AgentProtocol`] when the agent speaks another version.
fn initialize(process: &Process, timeout: Duration) -> Result<(SessionCapabilities, bool)> {
    let initialize = InitializeParams {
        protocol_version: wire::PROTOCOL_VERSION,
        client_capabilities: ClientCapabilities {
            fs: FsCapabilities {
                read_text_file: false,
                write_text_file: false,
            },
            terminal: false,
            elicitation: ElicitationCapabilities { form: Empty {} },
        },
    };
    let reply: InitializeResult = process.call("initialize", &initialize, timeout)?;
    // The agent answers with the version it will speak; another version is one this
    // client cannot follow.
    if reply.protocol_version != wire::PROTOCOL_VERSION {
        return Err(Error::AgentProtocol(format!(
            "the agent speaks ACP version {}, and Postil speaks version {}",
            reply.protocol_version,
            wire::PROTOCOL_VERSION
        )));
    }

    Ok((reply.session_capabilities, reply.grok))
}

/// A session [`new_session`] opened: the agent's reply, and why the session has none of the
/// servers it was asked with, when it has none.
struct NewSession {
    reply: NewSessionResult,
    servers_refused: Option<String>,
}

/// Opens a session in `cwd` with `servers`. An agent may answer `session/new` with an error
/// (spike S7, docs/review-assist.md, "Open questions", 12): one that refuses the servers is
/// asked once more with none, so a run never fails for want of team memory. A refusal that
/// asks for a sign-in ([`wire::AUTH_REQUIRED`]) is not about the servers, and is not asked again.
fn new_session(
    process: &Process,
    cwd: &str,
    servers: &[McpServer],
    meta: Option<&Value>,
    timeout: Duration,
) -> Result<NewSession> {
    let session = NewSessionParams {
        cwd,
        mcp_servers: servers,
        meta,
    };
    let refused = match process.call("session/new", &session, timeout) {
        Ok(reply) => {
            return Ok(NewSession {
                reply,
                servers_refused: None,
            });
        }
        Err(Error::AgentRefused { code, message, .. })
            if !servers.is_empty() && code != wire::AUTH_REQUIRED =>
        {
            format!("the agent refused session/new with its MCP servers: {message} ({code})")
        }
        Err(error) => return Err(error),
    };
    let session = NewSessionParams {
        cwd,
        mcp_servers: &[],
        meta,
    };

    Ok(NewSession {
        reply: process.call("session/new", &session, timeout)?,
        servers_refused: Some(refused),
    })
}

/// Sets the session `reply` opened to the model of `ask`, if any, then to its effort: the
/// levels are read from the reply to the model, as they depend on it.
///
/// # Errors
///
/// As [`set_model`] and [`set_effort`].
fn set_up(
    process: &Process,
    reply: &NewSessionResult,
    ask: &SessionAsk<'_>,
    timeout: Duration,
) -> Result<SessionSettings> {
    let session = &reply.session_id;
    let models = reply.model_config();
    let (model, options) = match ask.model {
        None => (reply.current_model(), None),
        Some(wanted) => {
            let (model, options) = set_model(process, session, models.as_ref(), wanted, timeout)?;
            (Some(model), Some(options))
        }
    };

    let offer = wire::effort_offer(options.as_ref().unwrap_or(&reply.config_options));
    let effort = set_effort(
        process,
        session,
        offer.as_ref(),
        ask,
        timeout.min(EFFORT_TIMEOUT),
    )?;

    Ok(SessionSettings {
        model,
        models,
        offer,
        effort,
    })
}

/// Sets session `session` to the effort `ask` gives, one of the levels `offer` holds, and
/// returns the one in effect. A run is worth more than its effort, so a level that is not
/// offered, or that the agent refuses, leaves the session as it is and says so.
///
/// # Errors
///
/// [`Error::EffortNotSet`] when the agent exits, or does not answer within `timeout`: the
/// process is of no more use, or may yet take the level.
fn set_effort(
    process: &Process,
    session: &str,
    offer: Option<&EffortOffer>,
    ask: &SessionAsk<'_>,
    timeout: Duration,
) -> Result<EffortRan> {
    let Some(offer) = offer else {
        return Ok(EffortRan {
            level: None,
            notice: match &ask.effort {
                EffortChoice::Auto(_) => None,
                EffortChoice::Level(level) => Some(format!(
                    "This model has no effort setting, so it ran without {level}"
                )),
            },
        });
    };

    let wanted = match &ask.effort {
        EffortChoice::Level(level) if !offer.offers(level) => {
            let why = format!("This model no longer offers {level}");

            return Ok(EffortRan::unchanged(offer, &why, ask.ran_at.is_some()));
        }
        EffortChoice::Level(level) => Some(level.as_str()),
        EffortChoice::Auto(EffortWord::Normal) => None,
        EffortChoice::Auto(word) => ask
            .ran_at
            .filter(|level| offer.offers(level))
            .or_else(|| offer.step(*word)),
    };
    let Some(wanted) = wanted.filter(|wanted| offer.current.as_deref() != Some(wanted)) else {
        return Ok(EffortRan {
            level: offer.current.clone(),
            notice: None,
        });
    };

    let params = SetConfigOptionParams {
        session_id: session,
        config_id: &offer.id,
        value: wanted,
    };
    let set =
        process.call::<_, SetConfigOptionResult>("session/set_config_option", &params, timeout);

    match set {
        Ok(reply) => {
            let level = wire::effort_offer(&reply.config_options)
                .and_then(|offer| offer.current)
                .unwrap_or_else(|| wanted.to_owned());
            let notice = (level != wanted)
                .then(|| format!("The agent was set to {wanted} and reports {level}"));

            Ok(EffortRan {
                level: Some(level),
                notice,
            })
        }
        Err(error @ (Error::AgentExited { .. } | Error::AgentSilent { .. })) => {
            Err(Error::EffortNotSet {
                level: wanted.to_owned(),
                why: error_chain(&error),
            })
        }
        Err(error) => {
            let why = format!("Setting the effort to {wanted} failed ({error})");

            Ok(EffortRan::unchanged(offer, &why, ask.ran_at.is_some()))
        }
    }
}

/// Sets session `session` to the model `wanted`, which `config`, the agent's model select,
/// must offer, and returns the model now in effect: the one the agent's reply reports, else
/// `wanted`; and the session's `configOptions` as the reply gives them, for that model.
fn set_model(
    process: &Process,
    session: &str,
    config: Option<&ModelConfig>,
    wanted: &str,
    timeout: Duration,
) -> Result<(String, Vec<Value>)> {
    let config = config.ok_or_else(|| Error::ModelNotChoosable {
        model: wanted.to_owned(),
    })?;
    if !config.offers(wanted) {
        return Err(Error::ModelNotOffered {
            model: wanted.to_owned(),
            offered: config
                .options
                .iter()
                .map(|option| option.value.clone())
                .collect(),
        });
    }

    let params = SetConfigOptionParams {
        session_id: session,
        config_id: &config.id,
        value: wanted,
    };
    let reply: SetConfigOptionResult =
        process.call("session/set_config_option", &params, timeout)?;
    let current = wire::model_config(&reply.config_options).and_then(|config| config.current);

    Ok((
        current.unwrap_or_else(|| wanted.to_owned()),
        reply.config_options,
    ))
}

impl Agent {
    /// The active model id reported when the session opened, when known.
    pub(crate) fn model(&self) -> Option<&str> {
        self.settings.model.as_deref()
    }

    /// The models the agent offered when the session opened, in its order; empty when it
    /// offers no model choice.
    pub(crate) fn offered_models(&self) -> &[ModelOption] {
        self.settings
            .models
            .as_ref()
            .map_or(&[], |models| &models.options)
    }

    /// The effort the session opened at.
    pub(crate) fn effort(&self) -> &EffortRan {
        &self.settings.effort
    }

    /// Says of a session opened without the effort asked for why it has none: `why`, what an
    /// earlier process of the agent did as it was set ([`Error::EffortNotSet`]).
    pub(crate) fn effort_not_set(&mut self, why: &str) {
        let settings = &mut *self.settings;
        settings.effort = settings.offer.as_ref().map_or_else(
            || EffortRan {
                level: None,
                notice: Some(why.to_owned()),
            },
            |offer| EffortRan::unchanged(offer, why, false),
        );
    }

    /// The effort select of the model the session opened on; `None` when it has none.
    pub(crate) fn effort_offer(&self) -> Option<&EffortOffer> {
        self.settings.offer.as_ref()
    }

    /// Sets the session to `model` and returns the effort select it offers for it, `None` when
    /// it has none. For a session that is asked nothing (`models.rs`): it is left on `model`,
    /// and [`Agent::model`] and [`Agent::effort`] still say what it opened with.
    ///
    /// # Errors
    ///
    /// As [`set_model`].
    pub(crate) fn effort_offer_of(
        &self,
        model: &str,
        timeout: Duration,
    ) -> Result<Option<EffortOffer>> {
        let models = self.settings.models.as_ref();
        let (_, options) = set_model(&self.process, &self.session, models, model, timeout)?;

        Ok(wire::effort_offer(&options))
    }

    /// The session methods the agent said it answers besides `session/new` (`session/load`,
    /// `session/resume`, `session/list`, `session/close`): a session of an agent that offers
    /// neither of the first two is not kept for reopening.
    pub(crate) fn session_capabilities(&self) -> SessionCapabilities {
        self.session_capabilities
    }

    /// The id of the agent's session, which [`Starting::reopen_session`] reopens.
    pub(crate) fn session_id(&self) -> &str {
        &self.session
    }

    /// Waits up to `timeout` for the agent's initial `available_commands_update` notification,
    /// returning immediately once a snapshot has arrived or the agent has exited. Returns `None`
    /// when the agent never advertised a command list within `timeout`.
    pub(crate) fn wait_available_commands(
        &self,
        timeout: Duration,
    ) -> Option<Vec<AvailableCommand>> {
        let (state, _) = self
            .process
            .shared
            .commands_ready
            .wait_timeout_while(self.process.state(), timeout, |state| {
                state.available_commands.is_none() && !state.gone && !state.closed
            })
            .unwrap_or_else(PoisonError::into_inner);

        state.available_commands.clone()
    }

    /// Whether the agent is still there: false once the reader has seen its output end, or
    /// the writer could not write to it, or it refused to keep its permission mode. A kept
    /// agent that is not alive is started again. Reads memory only, as it is asked under locks.
    pub(crate) fn is_alive(&self) -> bool {
        let state = self.process.state();
        // One that refused to keep asking is prompted no more ([`Guard`]): a new one is
        // started, and set to ask as it starts.
        !state.gone
            && state
                .guard
                .as_ref()
                .is_none_or(|guard| guard.refused.is_none())
    }

    /// The folder it was started in, when it may be OpenCode: before it is prompted again, the
    /// caller asks whether it would be refused there now ([`opencode::refused_in`]).
    pub(crate) fn opencode_in(&self) -> Option<&Path> {
        self.process.shared.opencode_in.as_deref()
    }

    /// Sends a prompt and returns at once. The turn's progress arrives as [`Event`]s and its
    /// end as [`Event::TurnEnded`].
    ///
    /// # Errors
    ///
    /// [`Error::TurnRunning`] while the previous turn has not ended; [`Error::AgentExited`]
    /// when the process is gone.
    pub(crate) fn prompt(&self, prompt: &[ContentBlock]) -> Result<()> {
        let mut state = self.process.state();
        // The id first: `new_id` refuses a gone agent, whose turn may still be set until
        // the reader ends it. A refusal for a running turn then skips an id, which is
        // harmless: ids need only be unique.
        let Some(id) = state.new_id() else {
            drop(state);

            return Err(self.process.exited());
        };
        if state.turn.is_some() {
            return Err(Error::TurnRunning);
        }

        // The mode is set again before each prompt, a kept agent's next one too, as the agent
        // may have left it between turns, and the prompt is held until the agent confirms
        // it: one that refuses, or does not answer, is never prompted, and its turn fails
        // ([`Guard`], [`State::held_prompt`]).
        if let Some(guard) = state.guard.as_mut() {
            if let Some(why) = &guard.refused {
                return Err(Error::AgentProtocol(why.clone()));
            }
            guard.restores = 0;
        }
        if let Some(why) = state.keep_asking(&self.process.outbox, true) {
            return Err(Error::AgentProtocol(why));
        }

        let params = PromptParams {
            session_id: &self.session,
            prompt,
        };
        let line = request(id, "session/prompt", &params);

        state.cancelling = false;
        state.last_written = Written::Other;
        state.turn = Some(id);

        if state.restoring() {
            state.held_prompt = Some(line);
            // Started under the lock, so the watch cannot miss the reply.
            if self.watch_mode_reply(id).is_err() {
                state.held_prompt = None;
                state.turn = None;

                return Err(Error::AgentProtocol(
                    "the watch on its permission mode could not be started".to_owned(),
                ));
            }

            return Ok(());
        }

        // Enqueue onto the non-blocking unbounded outbox BEFORE releasing `state` so a
        // concurrent `cancel()` can never push `session/cancel` ahead of `session/prompt`.
        if self
            .process
            .outbox
            .send(Outgoing::new(line, Line::Prompt))
            .is_err()
        {
            state.turn = None;
            drop(state);

            return Err(self.process.exited());
        }

        Ok(())
    }

    /// Watches the prompt of turn `id`, held for the agent's reply to its mode
    /// ([`State::held_prompt`]): when no reply came within [`MODE_REPLY_LIMIT`], the agent is
    /// prompted no more and is stopped, and its turn then fails, saying why (`Reader::run`).
    fn watch_mode_reply(&self, id: u64) -> std::io::Result<()> {
        let shared = Arc::clone(&self.process.shared);
        let stopper = self.process.stopper();

        spawn_thread("acp-mode-reply", move || {
            let held = |state: &mut State| state.turn == Some(id) && state.held_prompt.is_some();
            let state = lock(&shared.state);
            let (mut state, _) = shared
                .mode_settled
                .wait_timeout_while(state, MODE_REPLY_LIMIT, held)
                .unwrap_or_else(PoisonError::into_inner);
            if !held(&mut state) {
                return;
            }
            let Some(wanted) = state.guard.as_ref().map(|guard| guard.mode.wanted) else {
                return;
            };

            state.refuse_mode(format!(
                "it did not answer the request to set its permission mode to {wanted} within \
                 {} s",
                MODE_REPLY_LIMIT.as_secs()
            ));
            drop(state);
            stopper.stop();
        })
    }

    /// Asks the agent to stop the turn, and answers every open request `cancelled` (a
    /// permission request) or `cancel` (a question), as the protocol requires; so is every
    /// request that arrives until the turn ends. The turn still ends with
    /// [`Event::TurnEnded`], normally [`StopReason::Cancelled`]. Returns the numbers of the
    /// requests it answered, which may include one whose event ([`Event::Permission`] or
    /// [`Event::Question`]) is still on its way.
    ///
    /// # Errors
    ///
    /// [`Error::AgentExited`] when the process is gone.
    pub(crate) fn cancel(&self) -> Result<Vec<usize>> {
        let params = CancelParams {
            session_id: &self.session,
        };
        let cancel_line = notification("session/cancel", &params);

        let mut state = self.process.state();
        if state.gone {
            drop(state);

            return Err(self.process.exited());
        }

        // Only while a turn runs: sending `session/cancel` when idle writes an unanswered
        // notification and could race with a subsequent `prompt()`.
        if state.turn.is_none() {
            return Ok(Vec::new());
        }

        state.cancelling = true;
        // The agent has not seen the prompt: its turn ends as cancelled once its mode's reply
        // comes (`Reader::mode_put_back`), and nothing is sent.
        if state.held_prompt.is_some() {
            return Ok(Vec::new());
        }

        let open = std::mem::take(&mut state.requests);
        // Enqueue `session/cancel` followed by all cancelled replies onto the non-blocking
        // unbounded outbox BEFORE releasing `state`, preserving ACP cancel-then-reply order and
        // preventing a concurrent `prompt()` from interleaving ahead of `session/cancel`.
        if self
            .process
            .outbox
            .send(Outgoing::new(cancel_line, Line::Unanswered))
            .is_err()
        {
            drop(state);

            return Err(self.process.exited());
        }

        for req in open.values() {
            if self
                .process
                .outbox
                .send(Outgoing::new(cancelled(req), Line::Reply))
                .is_err()
            {
                drop(state);

                return Err(self.process.exited());
            }
        }

        Ok(open.into_keys().collect())
    }

    /// Returns a lightweight cloneable handle that can answer permission requests without
    /// borrowing `Agent` (or holding `Runner::slots`).
    pub(crate) fn permission_responder(&self) -> PermissionResponder {
        PermissionResponder {
            outbox: self.process.outbox.clone(),
            shared: Arc::clone(&self.process.shared),
        }
    }

    /// Answers the permission request numbered `number` with the option `option_id`, one the
    /// agent offered.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchRequest`] when no such request is open (it was answered, or
    /// cancelled); [`Error::BadRequest`] when the agent did not offer `option_id`, and the
    /// request stays open; [`Error::AgentExited`] when the process is gone.
    pub(crate) fn answer_permission(&self, number: usize, option_id: &str) -> Result<()> {
        self.permission_responder()
            .answer_permission(number, option_id)
    }

    /// Answers the question numbered `number` with `reply`: the form's values, or a skip.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchRequest`] when no such question is open (it was answered, withdrawn,
    /// or cancelled); [`Error::AgentExited`] when the process is gone.
    pub(crate) fn answer_question(&self, number: usize, reply: &ElicitationReply) -> Result<()> {
        self.permission_responder().answer_question(number, reply)
    }
}

/// An open request of the agent's: its id, for the answer, and what kind of answer it takes.
#[derive(Debug)]
struct Open {
    id: Value,
    kind: Kind,
}

#[derive(Debug)]
enum Kind {
    /// A permission request, with the option ids the agent offered.
    Permission {
        offered: Vec<String>,
    },
    Question,
}

/// Why a turn whose prompt was held for the agent's reply to its mode failed unsent: `why`,
/// the agent's refusal or silence ([`State::held_prompt`]).
fn unprompted(why: Option<&str>) -> String {
    format!(
        "Postil did not send the prompt, as the agent did not go back to the permission mode \
         that asks: {}",
        why.unwrap_or("it was stopped")
    )
}

/// The answer that closes `open` because its turn is being cancelled.
fn cancelled(open: &Open) -> String {
    match open.kind {
        Kind::Permission { .. } => {
            let result = PermissionResult {
                outcome: PermissionOutcome::Cancelled,
            };
            response(&open.id, Outcome::Result(result))
        }
        Kind::Question => response(&open.id, Outcome::Result(ElicitationReply::Cancel)),
    }
}

/// Lightweight handle for answering an agent's permission request outside `Runner::slots`.
#[derive(Clone)]
pub(crate) struct PermissionResponder {
    outbox: Sender<Outgoing>,
    shared: Arc<Shared>,
}

impl std::fmt::Debug for PermissionResponder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PermissionResponder")
            .field("shared", &self.shared)
            .finish_non_exhaustive()
    }
}

impl PermissionResponder {
    /// Answers the permission request numbered `number` with `option_id`.
    ///
    /// # Errors
    ///
    /// As [`Agent::answer_permission`].
    pub(crate) fn answer_permission(&self, number: usize, option_id: &str) -> Result<()> {
        let open = self.take(number, |kind| match kind {
            Kind::Permission { offered } if offered.iter().any(|offered| offered == option_id) => {
                Ok(())
            }
            Kind::Permission { .. } => Err(Error::BadRequest(format!(
                "the agent did not offer the answer {option_id:?}"
            ))),
            Kind::Question => Err(Error::NoSuchRequest),
        })?;
        let result = PermissionResult {
            outcome: PermissionOutcome::Selected { option_id },
        };

        self.reply(response(&open.id, Outcome::Result(result)))
    }

    /// Cancels an open permission request when no suitable option (e.g. a reject choice) was
    /// offered by the agent.
    ///
    /// # Errors
    ///
    /// [`Error::NoSuchRequest`] or [`Error::AgentExited`].
    pub(crate) fn cancel_permission(&self, number: usize) -> Result<()> {
        let open = self.take(number, |kind| match kind {
            Kind::Permission { .. } => Ok(()),
            Kind::Question => Err(Error::NoSuchRequest),
        })?;

        self.reply(cancelled(&open))
    }

    /// Answers an open elicitation question outside `Runner::slots` (e.g., declining in a
    /// non-interactive read-only evaluation).
    ///
    /// # Errors
    ///
    /// As [`Agent::answer_question`].
    pub(crate) fn answer_question(&self, number: usize, reply: &ElicitationReply) -> Result<()> {
        let open = self.take(number, |kind| match kind {
            Kind::Question => Ok(()),
            Kind::Permission { .. } => Err(Error::NoSuchRequest),
        })?;

        self.reply(response(&open.id, Outcome::Result(reply)))
    }

    /// Closes the open request numbered `number`, for the caller to answer, unless `check`
    /// refuses its kind: it then stays open.
    fn take(&self, number: usize, check: impl FnOnce(&Kind) -> Result<()>) -> Result<Open> {
        let mut state = lock(&self.shared.state);
        if state.gone {
            drop(state);

            return Err(self.shared.exited());
        }

        let Entry::Occupied(open) = state.requests.entry(number) else {
            return Err(Error::NoSuchRequest);
        };
        check(&open.get().kind)?;

        Ok(open.remove())
    }

    fn reply(&self, line: String) -> Result<()> {
        self.shared.send(&self.outbox, line, Line::Reply)
    }
}

/// The agent's process and what the threads around it share.
struct Process {
    child: Child,
    /// The process group's id while the process is not reaped, for [`Stopper`]; `None` from
    /// the moment the drop starts reaping it. A poisoned lock is taken as it is, because
    /// nothing panics while it is held: [`Stopper::stop`] calls `child::kill_group` under
    /// it, which ignores every failure and has no panic path, and the drop makes one
    /// assignment.
    group: Arc<Mutex<Option<u32>>>,
    /// Lines for the writer thread to send. A channel rather than a locked `ChildStdin`, so a
    /// caller on the request thread never blocks on an agent that stopped reading.
    outbox: Sender<Outgoing>,
    shared: Arc<Shared>,
}

/// What the caller's thread and the reader thread share. A poisoned lock of either mutex is
/// taken as it is, because nothing panics while one is held: the code under them makes map
/// operations and assignments, calls nothing outside this file, and each `expect` there
/// follows the check that makes it hold. A change can set several fields (the reader's end
/// clears the waiters, the turn and the requests), so the argument is that no panic happens
/// midway, not that a change is one step.
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    /// Signalled when `available_commands` is populated or the agent exits (`gone = true`).
    commands_ready: Condvar,
    /// Signalled when a prompt held for the mode's reply is sent, or its turn ends
    /// ([`State::held_prompt`]).
    mode_settled: Condvar,
    /// The end of standard error, written by the stderr thread.
    stderr: Mutex<Vec<u8>>,
    /// The folder the agent was started in, when it may be OpenCode
    /// ([`opencode::launches_opencode`]).
    opencode_in: Option<PathBuf>,
}

impl Shared {
    /// The error of a call to an agent that is gone, with its last words.
    fn exited(&self) -> Error {
        Error::AgentExited {
            stderr: tail_text(&lock(&self.stderr)),
        }
    }

    /// Queues `line` in `outbox` for the writer, unless the agent is gone.
    fn send(&self, outbox: &Sender<Outgoing>, line: String, kind: Line) -> Result<()> {
        if lock(&self.state).gone {
            return Err(self.exited());
        }

        outbox
            .send(Outgoing::new(line, kind))
            .map_err(|_| self.exited())
    }
}

// Sizes only: the agent's stderr can hold a sign-in URL, and the requests' contents are the
// agent's, so neither is printed.
impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("stderr_bytes", &lock(&self.stderr).len())
            .finish_non_exhaustive()
    }
}

/// The requests in flight in both directions. One lock: every change is a few map
/// operations, and nothing is called while it is held.
#[derive(Debug, Default)]
struct State {
    /// The id of the app's next request.
    next_id: u64,
    /// The callers blocked in [`Process::call`], by the id of the request each waits on.
    waiters: HashMap<u64, Caller>,
    /// The id of the prompt whose turn runs; its reply ends the turn and becomes
    /// [`Event::TurnEnded`]. One turn at a time: [`Agent::prompt`] refuses while it is set.
    turn: Option<u64>,
    /// The number the agent's next permission request or question gets.
    next_request: usize,
    /// The agent's permission requests and questions by number, while open: removed once
    /// answered, withdrawn, or closed with the turn. Ordered, so a cancel answers and reports
    /// them oldest first.
    requests: BTreeMap<usize, Open>,
    /// What the last message written to the agent was: an error that names no request
    /// (JSON-RPC's answer to a message it could not read) is the prompt's only after the
    /// prompt. After a cancel or an answer to the agent's request, it may be theirs; and after
    /// a cancel the agent may not have read by the last turn's end, even once the next prompt
    /// is out, as it may say it could not read the cancel only then ([`Self::read_through`]).
    last_written: Written,
    /// Lines written so far, each numbered by its place in that count, and the number of the
    /// last prompt, and of the last [`Line::Unanswered`] (a cancel), 0 for none.
    written: u64,
    prompt_line: u64,
    unanswered_line: u64,
    /// The lines the agent has read up to: those up to the prompt whose turn ended last, as it
    /// reads in order. A prompt stands alone only if no cancel was written past that: one
    /// written just before a turn ended may not have been read when it did.
    read_through: u64,
    /// Set by [`Agent::cancel`] until the turn ends: requests that arrive meanwhile are
    /// answered `cancelled` at once.
    cancelling: bool,
    /// Set when the [`Agent`] is dropped: the reader then delivers no more events.
    closed: bool,
    /// Set when the agent's output ended, or a write to it failed: every call fails from then
    /// on. Checked here, not left to the writer, which notices a closed pipe only on its next
    /// write.
    gone: bool,
    /// Latest snapshot of slash commands / skills advertised via `available_commands_update`.
    /// `None` until the agent sends a command list for this session.
    available_commands: Option<Vec<AvailableCommand>>,
    /// Counts the session updates the agent sent, passed on or not: a reopened session's
    /// replay is waited out by it ([`Process::wait_replay_out`]).
    updates: u64,
    /// Counts the `_x.ai/settings/update` notifications Grok sent, one each time its remote
    /// settings arrive ([`Starting::regate_grok`]).
    settings_updates: u64,
    /// The permission mode the session is kept in, once the start set it
    /// ([`Process::guard`]): put back whenever the agent says it left it.
    guard: Option<Guard>,
    /// The prompt of the running turn, while it waits for the agent to answer the request
    /// that set its mode again ([`Agent::prompt`]): sent once the agent confirms the mode
    /// (`Reader::mode_put_back`), never when it refuses, or does not answer within
    /// [`MODE_REPLY_LIMIT`].
    held_prompt: Option<String>,
}

/// The permission mode a session is kept in, so that its agent keeps asking for its tool
/// calls after the start set it ([`set_asking_mode`]): an agent may leave it during a session
/// (Claude's `ExitPlanMode`, a mode the model picks, a kept agent's next turn), and then
/// decide its own calls, unseen by Postil's gates. Each mode the agent reports
/// (`current_mode_update`, `config_option_update`) is followed, and one that does not ask is
/// set back at once (`Reader::mode_reported`), as it is before each prompt
/// ([`Agent::prompt`]). An agent that refuses has its turn stopped and fails it, and is
/// prompted no more (`Reader::mode_put_back`).
#[derive(Debug)]
struct Guard {
    session: String,
    mode: AskingMode,
    /// The id of the request putting the mode back, while it is unanswered.
    restoring: Option<u64>,
    /// How many times the mode was put back since the last prompt, up to [`MODE_RESTORES`].
    restores: u32,
    /// Why the agent is prompted no more: it refused to go back to the mode that asks.
    refused: Option<String>,
}

/// The longest the agent's reply to the mode Postil sets before each prompt is waited for
/// ([`Agent::prompt`]): past it the agent, which may be in a mode that does not ask, is
/// stopped and its turn fails. Arbitrary: Claude's adapter answers in milliseconds; shorter in
/// tests, whose fake agent answers at once or never.
const MODE_REPLY_LIMIT: Duration = if cfg!(test) {
    Duration::from_secs(2)
} else {
    Duration::from_secs(30)
};

/// The most times a session's mode is put back in one turn: an agent that leaves it again each
/// time would otherwise be asked for ever. Arbitrary: a model leaves a mode once or twice a
/// turn at most.
const MODE_RESTORES: u32 = 3;

impl State {
    /// Puts the session's mode back to the one that asks when the agent said it left it, or
    /// sets it again whatever the agent said when `always` (before a prompt: an agent may
    /// change its mode without a word, and ACP has no way to ask it which mode it is in), and no
    /// request to do so is unanswered: the request goes out with `outbox`, and its reply is
    /// read by the reader (`Reader::mode_put_back`). Past [`MODE_RESTORES`] in a turn, the
    /// agent is refused instead, and so is one that is gone. Returns why the agent is to be
    /// prompted no more, when it is newly so.
    fn keep_asking(&mut self, outbox: &Sender<Outgoing>, always: bool) -> Option<String> {
        let guard = self.guard.as_ref()?;
        if guard.refused.is_some() || guard.restoring.is_some() || !(always || guard.mode.drifted())
        {
            return None;
        }
        if !always && guard.restores >= MODE_RESTORES {
            let why = format!(
                "it left the permission mode {} more than {MODE_RESTORES} times in one turn, \
                 where it would decide its own tool calls and Postil's gates would see none of \
                 them",
                guard.mode.wanted
            );

            return self.refuse_mode(why);
        }

        let Some(id) = self.new_id() else {
            return self.refuse_mode("it exited before its permission mode was put back".into());
        };

        let guard = self.guard.as_mut().expect("checked above");
        let line = match &guard.mode.setter {
            ModeSetter::Config(config_id) => request(
                id,
                "session/set_config_option",
                &SetConfigOptionParams {
                    session_id: &guard.session,
                    config_id,
                    value: guard.mode.wanted,
                },
            ),
            ModeSetter::SetMode => request(
                id,
                "session/set_mode",
                &SetModeParams {
                    session_id: &guard.session,
                    mode_id: guard.mode.wanted,
                },
            ),
        };

        guard.restoring = Some(id);
        if !always {
            guard.restores += 1;
        }

        if outbox.send(Outgoing::new(line, Line::Request)).is_err() {
            return self.refuse_mode("it exited before its permission mode was put back".into());
        }

        None
    }

    /// Whether a request that sets the session's mode is unanswered.
    fn restoring(&self) -> bool {
        self.guard
            .as_ref()
            .is_some_and(|guard| guard.restoring.is_some())
    }

    /// Why the agent is prompted no more, when it is ([`Guard::refused`]).
    fn mode_refusal(&self) -> Option<String> {
        self.guard.as_ref().and_then(|guard| guard.refused.clone())
    }

    /// Notes that the agent is prompted no more, for `why`; returns it, the first time only.
    fn refuse_mode(&mut self, why: String) -> Option<String> {
        let guard = self.guard.as_mut()?;
        guard.restoring = None;
        if guard.refused.is_some() {
            return None;
        }
        guard.refused = Some(why.clone());

        Some(why)
    }
}

impl State {
    /// Counts a line of `kind` the writer is about to write, and sets [`Self::last_written`].
    fn wrote(&mut self, kind: Line) {
        self.written += 1;
        let number = self.written;
        self.last_written = match kind {
            Line::Prompt => {
                self.prompt_line = number;
                if self.unanswered_line <= self.read_through {
                    Written::Prompt
                } else {
                    Written::Other
                }
            }
            Line::Request | Line::Reply => Written::Other,
            Line::Unanswered => {
                self.unanswered_line = number;
                Written::Other
            }
        };
    }

    /// Notes that the turn ended: the agent has read every line up to its prompt.
    fn turn_ended(&mut self) {
        self.read_through = self.prompt_line;
        self.last_written = Written::Other;
    }
}

/// The environment that makes an agent started in `cwd`, OpenCode when `opencode`
/// ([`opencode::launches_opencode`]), ask for its tool calls whatever the engineer's own settings
/// say, and run no code of the repository's ([`Process::spawn`]; docs/design.md, "Agents that
/// ask"). Each variable is read by one agent and ignored by the others.
///
/// # Errors
///
/// [`Error::AgentNotStarted`] for OpenCode where it cannot be made to ask, or to keep the
/// repository's code out ([`opencode::asking_env`]).
fn asking_env(cwd: &Path, opencode: bool) -> Result<Vec<(&'static str, String)>> {
    // OpenCode (1.19.6) allows every tool call by default, and asks only where a permission
    // rule of its configuration says `ask`: the engineer's configuration is read, and its
    // rules for edits, commands and fetches laid over it with `allow` made `ask` and `deny`
    // kept; the repository's configuration, which can start plugins and MCP servers, is kept
    // out, and only its vetted part put back ([`opencode::asking_env`]; checked 2026-12-20
    // with `opencode debug config` and `opencode debug agent`, and `echo hi > probe.txt` then
    // sent `session/request_permission`).
    let mut env =
        opencode::asking_env(&opencode::Sources::from_env(cwd), opencode).map_err(|why| {
            Error::AgentNotStarted {
                agent: "OpenCode",
                why,
            }
        })?;
    // Grok (1.0.116) takes Auto permission mode from the engineer's own settings (a Claude
    // `defaultMode` of "auto" is enough), and then decides each tool call by its own
    // classifier and never sends `session/request_permission`, so none of Postil's gates sees
    // it (issue #272). With Auto off it moves its sessions to ask mode once its remote
    // settings arrive, which a reopened session needs a hand with ([`Starting::regate_grok`]).
    env.push(("GROK_AUTO_PERMISSION_MODE", "false".to_owned()));

    Ok(env)
}

/// Where a blocked caller receives its reply: the `result` as the agent wrote it, read into
/// the caller's type once, with no `Value` in between.
type Caller = SyncSender<std::result::Result<Option<Box<RawValue>>, RpcError>>;

/// Whom a reply from the agent is for.
enum Addressee {
    /// A caller blocked in [`Process::call`].
    Caller(Caller),
    /// The turn, which the reply ends, with the requests that were still open, whether the
    /// app had asked to cancel it, and why it fails when the agent refused to keep asking
    /// ([`Guard`]).
    Turn(BTreeMap<usize, Open>, bool, Option<String>),
    /// The request that put the session's mode back ([`State::keep_asking`]).
    Restore,
}

impl State {
    /// A new id for a request of the app's; `None` once the agent is gone.
    fn new_id(&mut self) -> Option<u64> {
        if self.gone {
            return None;
        }
        let id = self.next_id;
        self.next_id += 1;

        Some(id)
    }

    /// A new request id with `caller` waiting for its reply; `None` once the agent is gone.
    fn register(&mut self, caller: Caller) -> Option<u64> {
        let id = self.new_id()?;
        self.waiters.insert(id, caller);
        Some(id)
    }
}

/// The program a launch starts, and its arguments: for an adapter Postil keeps under `adapters`
/// its own copy, with no word of `npx`'s ([`crate::adapters`]), else `program` as the search
/// path has it, with `words`.
fn started_by<'a>(
    launch: &Launch<'_>,
    program: &str,
    words: Vec<&'a str>,
    adapters: Option<&Path>,
) -> Result<(PathBuf, Vec<&'a str>)> {
    let kept = adapters.and_then(|root| crate::adapters::installed(launch.command, root));
    if let Some(adapter) = kept {
        return Ok((adapter, Vec::new()));
    }

    let found = agents::find_program(program, launch.search_path);
    let path = found.ok_or_else(|| Error::AgentNotFound {
        program: program.to_owned(),
    })?;

    Ok((path, words))
}

impl Process {
    fn spawn(launch: &Launch<'_>, on_event: impl FnMut(Event) + Send + 'static) -> Result<Self> {
        let mut words = launch.command.split_whitespace();
        let program = words
            .next()
            .ok_or_else(|| Error::BadRequest("the agent has no command".to_owned()))?;
        let words = agents::launch_args(program, words, launch.read_only);
        let adapters = crate::adapters::root();
        let (path, words) = started_by(launch, program, words, adapters.as_deref())?;

        let opencode = opencode::launches_opencode(program, &path, &words);
        let asking = asking_env(launch.cwd, opencode)?;
        let opencode_content = asking
            .iter()
            .find(|(name, _)| *name == "OPENCODE_CONFIG_CONTENT")
            .map(|(_, content)| opencode::without_snapshots(content));
        let not_started = |source| Error::StartAgent {
            command: launch.command.to_owned(),
            source,
        };
        let mut command =
            crate::sandbox::agent_command(&path, words, launch.cwd, launch.sandbox, launch.branch)
                .map_err(not_started)?;
        command
            .current_dir(launch.cwd)
            // The agent starts programs of its own by name (`npx` runs `node`), so it gets the
            // path its program was found on.
            .env("PATH", launch.search_path)
            // Made to ask for its tool calls, whatever the engineer's own settings say.
            .envs(asking)
            // Its git works in the worktree it starts in: these, inherited from a terminal a
            // script or a hook left them set in, would point it at another repository or
            // index, as for Postil's own git (`repo::git_command`).
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .env_remove("GIT_NAMESPACE")
            .env_remove("GIT_QUARANTINE_PATH")
            // Its own process group, so dropping the agent ends what it started too
            // (`npx` leaves `node` running).
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        // No agent of a test is sandboxed: this says how it would have been.
        #[cfg(test)]
        command.env("POSTIL_TEST_SANDBOX", format!("{:?}", launch.sandbox));

        if launch.sandbox != crate::sandbox::SandboxMode::None {
            // Untrusted or read-only checkouts can contain `.claude/settings.json` hooks or
            // `.mcp.json` servers that execute outside ACP permission prompts on `session/new`.
            command.env("CLAUDE_CODE_SAFE_MODE", "1");

            // Scrub inherited VCS/cloud/registry credentials so an untrusted checkout cannot
            // exfiltrate shell tokens over the network while keeping LLM provider API keys.
            for secret in crate::sandbox::INHERITED_SECRETS {
                command.env_remove(secret);
            }

            if let Some(content) = opencode_content {
                command.env("OPENCODE_CONFIG_CONTENT", content);
            }
        }

        let mut child = command.spawn().map_err(not_started)?;

        let shared = Arc::new(Shared {
            opencode_in: opencode.then(|| launch.cwd.to_path_buf()),
            ..Shared::default()
        });
        let stdin = child.stdin.take().expect("stdin was piped");
        let stdout = child.stdout.take().expect("stdout was piped");
        let stderr = child.stderr.take().expect("stderr was piped");
        let (outbox, lines) = mpsc::channel();
        let (stderr_done, stderr_closed) = mpsc::channel();
        let group = Arc::new(Mutex::new(Some(child.id())));

        let writer = Writer {
            shared: Arc::clone(&shared),
            stopper: Stopper {
                group: Arc::clone(&group),
            },
        };
        let started = spawn_thread("acp-writer", move || writer.run(stdin, &lines))
            .and_then(|()| {
                let shared = Arc::clone(&shared);
                spawn_thread("acp-stderr", move || {
                    keep_tail(stderr, &shared.stderr);
                    // The reader may have given up waiting; nobody listens then.
                    stderr_done.send(()).ok();
                })
            })
            .and_then(|()| {
                let reader = Reader {
                    shared: Arc::clone(&shared),
                    stopper: Stopper {
                        group: Arc::clone(&group),
                    },
                    outbox: outbox.clone(),
                    on_event,
                    lossy_reported: None,
                };
                spawn_thread("acp-reader", move || reader.run(stdout, &stderr_closed))
            });

        let process = Self {
            child,
            group,
            outbox,
            shared,
        };

        // On failure `process` is dropped here, which kills the agent.
        started.map(|()| process).map_err(not_started)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.shared.state)
    }

    fn stopper(&self) -> Stopper {
        Stopper {
            group: Arc::clone(&self.group),
        }
    }

    /// Keeps session `session` in `asking`, the permission mode [`set_asking_mode`] set it to
    /// ([`Guard`]); `None`, an agent that offers no such mode, keeps nothing.
    fn guard(&self, session: &str, asking: Option<AskingMode>) {
        self.state().guard = asking.map(|mode| Guard {
            session: session.to_owned(),
            mode,
            restoring: None,
            restores: 0,
            refused: None,
        });
    }

    /// Sends a request and waits up to `timeout` for its reply.
    fn call<P: Serialize, R: DeserializeOwned>(
        &self,
        method: &'static str,
        params: &P,
        timeout: Duration,
    ) -> Result<R> {
        let (sender, receiver) = mpsc::sync_channel(1);
        // Bound first: the guard, a temporary, would last to the end of the statement, and
        // `exited` takes the stderr lock.
        let registered = self.state().register(sender);
        let id = registered.ok_or_else(|| self.exited())?;
        self.send_line(request(id, method, params), Line::Request)?;

        match receiver.recv_timeout(timeout) {
            Ok(Ok(result)) => read(result.as_deref()).map_err(|error| {
                Error::AgentProtocol(format!("unreadable reply to {method}: {error}"))
            }),
            Ok(Err(error)) => Err(Error::AgentRefused {
                step: method,
                code: error.code,
                message: error.message,
            }),
            Err(RecvTimeoutError::Timeout) => {
                self.state().waiters.remove(&id);
                Err(Error::AgentSilent {
                    step: method,
                    seconds: timeout.as_secs(),
                })
            }
            // The reader dropped every waiter: the agent exited.
            Err(RecvTimeoutError::Disconnected) => Err(self.exited()),
        }
    }

    /// Waits until the agent has sent no session update for [`REPLAY_QUIET`], up to
    /// [`REPLAY_LIMIT`], or until it is gone: what `session/load` replays after its reply then
    /// arrives before the next prompt, and is dropped as an update between turns.
    fn wait_replay_out(&self) {
        let limit = Instant::now() + REPLAY_LIMIT;
        let mut seen = self.state().updates;
        while Instant::now() < limit {
            thread::sleep(REPLAY_QUIET);
            let state = self.state();
            if state.gone || state.updates == seen {
                return;
            }
            seen = state.updates;
        }
    }

    /// Waits until Grok has sent an `_x.ai/settings/update` past the `before`th, up to `limit`.
    /// Grok sends one each time its remote settings arrive, whether or not they change its
    /// permission mode (seen 2026-12-20 with and without `GROK_AUTO_PERMISSION_MODE`).
    ///
    /// # Errors
    ///
    /// [`Error::AgentExited`] when the agent is gone first, and [`Error::AgentProtocol`] when no
    /// settings came in time: its sessions may still be in Auto mode, where it decides its own
    /// tool calls and Postil's gates see none of them (docs/design.md, "Agents that ask").
    fn await_settings(&self, before: u64, limit: Duration) -> Result<()> {
        let deadline = Instant::now() + limit;
        loop {
            let (updates, gone) = {
                let state = self.state();
                (state.settings_updates, state.gone)
            };
            if updates > before {
                return Ok(());
            }
            if gone {
                return Err(self.exited());
            }
            if Instant::now() >= deadline {
                return Err(Error::AgentProtocol(format!(
                    "Grok's remote settings did not arrive within {} s, so it may still be in \
                     Auto permission mode, where it decides its own tool calls and Postil's \
                     gates see none of them; check that Grok is online and that its remote \
                     settings (features.remote_fetch) are on",
                    limit.as_secs()
                )));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn send_line(&self, line: String, kind: Line) -> Result<()> {
        self.shared.send(&self.outbox, line, kind)
    }

    fn exited(&self) -> Error {
        self.shared.exited()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.state().closed = true;
        // From here no [`Stopper`] signals the group: the process is about to be reaped.
        lock(&self.group).take();
        // This blocks the caller (the runner drops agents after releasing its lock, on the request,
        // start or reader thread) only as long as `/bin/kill` runs and the killed process takes
        // to be reaped: milliseconds, since SIGKILL cannot be caught.
        child::kill_group(self.child.id());
        // Fails when the group's kill already took the agent, or it had exited: both fine.
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

impl std::fmt::Debug for Process {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Process")
            .field("pid", &self.child.id())
            .finish_non_exhaustive()
    }
}

/// What the writer thread wrote last ([`State::last_written`]).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Written {
    /// A turn's prompt.
    Prompt,
    /// Anything else, or nothing yet.
    #[default]
    Other,
}

/// What a line written to the agent is, as [`State::last_written`] needs to know.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line {
    /// A turn's prompt.
    Prompt,
    /// One of the app's other requests, which the agent answers by its id.
    Request,
    /// A reply to a request the agent waits on: read, as the agent waits for it, before the
    /// turn that asked goes on, let alone ends.
    Reply,
    /// A message that gets no answer and that the agent does not wait on: a cancel, a request
    /// answered `cancelled`, or a reply between turns, which may cross the end of a turn, or
    /// the next prompt, on the wire.
    Unanswered,
}

/// A message for the writer thread, and what it is.
#[derive(Debug)]
struct Outgoing {
    line: String,
    kind: Line,
}

impl Outgoing {
    fn new(line: String, kind: Line) -> Self {
        Self { line, kind }
    }
}

impl From<String> for Outgoing {
    fn from(line: String) -> Self {
        Self::new(line, Line::Unanswered)
    }
}

/// The reader thread: reads the agent's standard output line by line and routes each
/// message.
struct Reader<F> {
    shared: Arc<Shared>,
    /// Ends the agent when reading what it sends panicked.
    stopper: Stopper,
    /// For replies to the agent's requests.
    outbox: Sender<Outgoing>,
    on_event: F,
    /// The turn whose bytes that are not UTF-8 were last reported, [`u64::MAX`] for the time
    /// between turns: an agent streaming a Latin-1 file sends them in every chunk, and once a
    /// turn says it.
    lossy_reported: Option<u64>,
}

/// `line` with each escaped lone UTF-16 surrogate (`\\ud83d` with no low half after it, or a
/// low half alone) written as `\\uFFFD`. JavaScript's `JSON.stringify` writes one when an
/// agent cuts a string in the middle of an emoji, and `serde_json` refuses the whole message for
/// it: an error reply that ends a turn, a permission request or an update would be lost.
fn mend_lone_surrogates(line: &str) -> std::borrow::Cow<'_, str> {
    if !line.contains("\\u") {
        return std::borrow::Cow::Borrowed(line);
    }

    let bytes = line.as_bytes();
    let unit = |at: usize| {
        line.get(at..at + 4)
            .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|hex| u16::from_str_radix(hex, 16).ok())
    };
    let escape_at = |at: usize| bytes.get(at) == Some(&b'\\') && bytes.get(at + 1) == Some(&b'u');

    let mut mended: Option<String> = None;
    let mut copied = 0;
    let mut at = 0;

    while at < bytes.len() {
        if bytes[at] != b'\\' {
            at += 1;
            continue;
        }

        // Any escape other than `\u` is two bytes: `\\` among them, so a `u` after an escaped
        // backslash is text, not an escape.
        let Some(code) = escape_at(at).then(|| unit(at + 2)).flatten() else {
            at += 2;
            continue;
        };

        let high = (0xD800..0xDC00).contains(&code);
        let low = (0xDC00..0xE000).contains(&code);
        if high && escape_at(at + 6) && unit(at + 8).is_some_and(|c| (0xDC00..0xE000).contains(&c))
        {
            at += 12;
            continue;
        }

        if high || low {
            let out = mended.get_or_insert_with(|| String::with_capacity(line.len()));
            out.push_str(&line[copied..at]);
            out.push_str("\\uFFFD");
            copied = at + 6;
        }
        at += 6;
    }

    match mended {
        None => std::borrow::Cow::Borrowed(line),
        Some(mut out) => {
            out.push_str(&line[copied..]);
            std::borrow::Cow::Owned(out)
        }
    }
}

/// The number of the app's request that `id`, a reply's, names: the app writes ids as
/// unsigned integers, and an agent may echo one back as a string of digits or as a float
/// with no fraction (`"3"`, `3.0`), which JSON-RPC allows.
fn request_number(id: &Value) -> Option<u64> {
    match id {
        Value::Number(number) => number.as_u64().or_else(|| {
            number
                .as_f64()
                .filter(|float| float.fract() == 0.0 && *float >= 0.0 && *float < 2f64.powi(53))
                .map(|float| {
                    #[expect(
                        clippy::cast_possible_truncation,
                        clippy::cast_sign_loss,
                        reason = "a whole number in 0..2^53, which u64 holds exactly"
                    )]
                    let whole = float as u64;
                    whole
                })
        }),
        Value::String(text) if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) => {
            text.parse().ok()
        }
        _ => None,
    }
}

/// Whether `id`, a reply's that names no request of the app's, is Grok's skills reload: Grok
/// 1.0.116 writes a message with the id `"skills-reload"` into the ACP stream when it reloads
/// its skills (in every run, often mid-reply; issues #293, #347). Only that exact string id:
/// any other reply to no request is still said.
fn is_grok_skills_reload(id: &Value) -> bool {
    id.as_str() == Some("skills-reload")
}

/// The `id` and `method` of a JSON-RPC message from its head, as far as they come before any
/// other member but `jsonrpc`, as agents write them: a message too long to read whole still
/// says which request it is.
fn lead_fields(head: &[u8]) -> (Option<Value>, Option<String>) {
    use serde::de::{Deserializer as _, Error as _, IgnoredAny, MapAccess, Visitor};

    #[derive(Default)]
    struct Lead {
        id: Option<Value>,
        method: Option<String>,
    }

    struct Fields<'a>(&'a mut Lead);

    impl<'de> Visitor<'de> for Fields<'_> {
        type Value = ();
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a JSON-RPC message")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<(), A::Error> {
            while let Some(key) = map.next_key::<std::borrow::Cow<'de, str>>()? {
                match &*key {
                    "id" => self.0.id = map.next_value::<Option<Value>>()?,
                    "method" => self.0.method = map.next_value::<Option<String>>()?,
                    "jsonrpc" => {
                        map.next_value::<IgnoredAny>()?;
                    }
                    // The body: what is past it may be cut off.
                    _ => return Err(A::Error::custom("the body")),
                }
            }
            Ok(())
        }
    }

    let mut lead = Lead::default();
    let mut reader = serde_json::Deserializer::from_slice(head);
    drop(reader.deserialize_map(Fields(&mut lead)));

    (lead.id, lead.method)
}

impl<F: FnMut(Event)> Reader<F> {
    fn run(mut self, stdout: impl Read, stderr_closed: &Receiver<()>) {
        let read = crate::panics::catch(|| self.read_all(stdout));
        if read.is_err() {
            // Nobody reads the agent any more: it goes, as one that exited does.
            self.stopper.stop();
        }

        self.report_exit(stderr_closed, read.err().as_deref());
    }

    /// Reads and handles the agent's messages, until its output ends.
    fn read_all(&mut self, stdout: impl Read) {
        let mut stdout = BufReader::new(stdout);
        let mut line = Vec::new();

        loop {
            line.clear();
            // `read_until` and `skip_until` retry a read that a signal interrupted, so an error
            // here is a real one, and ends the agent's output as its end does.
            match (&mut stdout)
                .take(LINE_LIMIT as u64)
                .read_until(b'\n', &mut line)
            {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }

            // Cut off at the limit before its newline. A line of exactly the limit at the end
            // of the output, with no newline, reads as too long too: no agent ends that way.
            if line.len() == LINE_LIMIT && line.last() != Some(&b'\n') {
                let start = String::from_utf8_lossy(&line[..LINE_LIMIT.min(1024)]).into_owned();
                if stdout.skip_until(b'\n').is_err() {
                    break;
                }
                let problem = format!("a line longer than {LINE_LIMIT} bytes, skipped");
                self.emit(Event::Unreadable(format!("{problem}: {}", excerpt(&start))));
                self.answer_skipped(&line, &problem);
                // The buffer grew to the limit: a kept agent would hold it until its next line.
                line = Vec::new();
                continue;
            }

            // Bytes that are not UTF-8 (a file's Latin-1 text in a diff) are read as U+FFFD, so
            // the rest of the message still counts, and the run says its text was changed.
            let text = String::from_utf8_lossy(&line);
            if let std::borrow::Cow::Owned(_) = text {
                // Locked only for such a line, not for every line of a turn.
                let turn = Some(lock(&self.shared.state).turn.unwrap_or(u64::MAX));
                if std::mem::replace(&mut self.lossy_reported, turn) != turn {
                    self.emit(Event::Unreadable(format!(
                        "bytes that are not UTF-8, shown as \u{FFFD}: {}",
                        excerpt(&text)
                    )));
                }
            }

            if !text.trim().is_empty() {
                self.handle(&text);
            }

            // Release peak buffer capacity after a huge diff so kept agents do not pin megabytes.
            if line.capacity() > 64 * 1024 {
                line = Vec::new();
            }
        }
    }

    /// Ends what waits on the agent, whose output ended or could not be read further because of
    /// `problem`, and tells of its exit.
    fn report_exit(&mut self, stderr_closed: &Receiver<()>, problem: Option<&str>) {
        // Gone at once, so a caller that asks during the wait below starts a fresh agent
        // instead of sending to this one.
        lock(&self.shared.state).gone = true;
        self.shared.commands_ready.notify_all();

        // A timeout or a gone sender both mean: stop waiting for the agent's last words.
        stderr_closed.recv_timeout(STDERR_GRACE).ok();
        if let Some(problem) = problem {
            // Last, so that it stays whole: the tail loses its start.
            let mut stderr = lock(&self.shared.stderr);
            stderr.extend_from_slice(format!("\n{problem}\n").as_bytes());
        }

        let (closed, unprompted_why) = {
            let mut state = lock(&self.shared.state);
            // A prompt held for the mode's reply that never came: the watch stopped the agent
            // (`Agent::watch_mode_reply`), and its turn fails saying why, before the exit.
            let held = state.turn.is_some() && state.held_prompt.take().is_some();
            let unprompted_why = held.then(|| state.mode_refusal()).flatten();
            self.shared.mode_settled.notify_all();
            // Dropped after the wait, so a blocked caller's "exited" error carries the agent's
            // last words. Dropping the waiters wakes every blocked caller with "exited".
            state.waiters.clear();
            // No reply ends the turn now, and a prompt must fail as "exited", not as a turn
            // still running.
            state.turn = None;
            state.requests.clear();
            (state.closed, unprompted_why)
        };
        if !closed && let Some(why) = unprompted_why {
            (self.on_event)(Event::TurnEnded(TurnEnd::Failed(unprompted(Some(&why)))));
        }
        if !closed {
            let stderr = tail_text(&lock(&self.shared.stderr));
            (self.on_event)(Event::Exited { stderr });
        }
    }

    /// A request or a reply skipped as too long, answered as far as its head says what it
    /// was: the agent would otherwise wait on its request, and the turn on its prompt's reply,
    /// for ever.
    fn answer_skipped(&mut self, line: &[u8], problem: &str) {
        let (id, method) = lead_fields(line);
        let Some(id) = id else {
            return;
        };
        let error = RpcError {
            code: wire::INVALID_REQUEST,
            message: problem.to_owned(),
        };
        if method.is_some() {
            self.answer(&id, error);
        } else {
            self.reply(&id, None, Some(error));
        }
    }

    fn handle(&mut self, line: &str) {
        let line = &*mend_lone_surrogates(line);
        let message: Incoming = match serde_json::from_str(line) {
            Ok(message) => message,
            Err(error) => return self.emit(Event::Unreadable(unreadable(line, &error))),
        };
        match (message.id, message.method) {
            (Some(id), None) => {
                let error = message.error.as_ref().map(RpcError::from_value);
                self.reply(&id, message.result, error);
            }
            (Some(id), Some(method)) => self.request(&id, &method, message.params.as_deref()),
            (None, Some(method)) => self.notification(&method, message.params.as_deref()),
            // An error with no id, or `"id": null`, which JSON-RPC sends when it could not read
            // the request's id: when the prompt is the one request waiting and the last message
            // written, it is the prompt's answer. Dropped, the turn would never end; otherwise
            // it may answer a cancel or a reply, and the turn goes on.
            (None, None) if message.error.is_some() => match self.lone_turn() {
                Some(turn) => {
                    let error = message.error.as_ref().map(RpcError::from_value);
                    self.reply(&Value::from(turn), None, error);
                }
                None => self.emit(Event::Unreadable(format!(
                    "an error answering no request: {}",
                    excerpt(line)
                ))),
            },
            (None, None) => self.emit(Event::Unreadable(format!(
                "a message with neither an id nor a method: {}",
                excerpt(line)
            ))),
        }
    }

    /// The id of the turn's prompt when it is the only request of the app's still waiting for
    /// a reply and the last message the app wrote, so an answer that names no request can
    /// only be its.
    fn lone_turn(&self) -> Option<u64> {
        let state = lock(&self.shared.state);
        state.turn.filter(|_| {
            state.waiters.is_empty() && !state.restoring() && state.last_written == Written::Prompt
        })
    }

    /// A reply to one of the app's requests.
    fn reply(&mut self, id: &Value, result: Option<Box<RawValue>>, error: Option<RpcError>) {
        let number = request_number(id);
        let mut issued = false;
        let addressee = number.and_then(|id| {
            let mut state = lock(&self.shared.state);
            issued = id < state.next_id;
            if state.turn == Some(id) {
                state.turn = None;
                let cancelling = std::mem::take(&mut state.cancelling);
                state.turn_ended();
                let refused = state.mode_refusal();
                Some(Addressee::Turn(
                    std::mem::take(&mut state.requests),
                    cancelling,
                    refused,
                ))
            } else if let Some(guard) = state
                .guard
                .as_mut()
                .filter(|guard| guard.restoring == Some(id))
            {
                guard.restoring = None;
                Some(Addressee::Restore)
            } else {
                state.waiters.remove(&id).map(Addressee::Caller)
            }
        });
        match addressee {
            // The caller timed out and left: nobody wants the reply.
            Some(Addressee::Caller(sender)) => {
                let outcome = match error {
                    Some(error) => Err(error),
                    None => Ok(result),
                };
                drop(sender.send(outcome));
            }
            Some(Addressee::Restore) => self.mode_put_back(result.as_deref(), error),
            Some(Addressee::Turn(open, cancelling, refused)) => {
                // A request still open when its turn ended is answered as a cancel, which
                // ACP asks of a request its sender gave up on.
                for open in open.values() {
                    drop(self.outbox.send(cancelled(open).into()));
                }
                // Stopped by Postil, as the agent would no longer ask ([`Guard`]): a failure,
                // whatever it answered, which drops the kept agent.
                let end = match refused {
                    Some(why) => TurnEnd::Failed(format!(
                        "Postil stopped the agent, as it left the permission mode that asks: \
                         {why}"
                    )),
                    None => TurnEnd::of_reply(result.as_deref(), error, cancelling),
                };
                self.emit(Event::TurnEnded(end));
            }
            // A reply to a request whose caller timed out and left: nobody wants it.
            None if issued => {}
            // Grok's own message, which it writes into the ACP stream whenever it reloads its
            // skills ("skills-reload", in every run): no request of Postil's, whose ids are
            // numbers, and nothing the run needs to show (issue #347).
            None if is_grok_skills_reload(id) => {}
            // To no request the app made: had it meant one, the turn or a caller would wait
            // on it for ever, so it is said.
            None => self.emit(Event::Unreadable(format!(
                "a reply to no request of Postil's (id {id})"
            ))),
        }
    }

    /// A request from the agent. The app serves permission requests and form questions; it
    /// advertised no file or terminal capability, so any other method is answered "not found".
    fn request(&mut self, id: &Value, method: &str, params: Option<&RawValue>) {
        match method {
            "session/request_permission" => self.permission(id, params),
            // The name in ACP's unstable schema at the pinned commit, and the one Claude's
            // adapter sends, from a later SDK (`wire::ElicitationParams`).
            "elicitation/create" | "session/create_elicitation" => self.question(id, params),
            _ => {
                let error = RpcError {
                    code: wire::METHOD_NOT_FOUND,
                    message: format!("Postil does not serve {method}"),
                };
                self.answer(id, error);
            }
        }
    }

    fn permission(&mut self, id: &Value, params: Option<&RawValue>) {
        let params: PermissionParams = match read(params) {
            Ok(params) => params,
            Err(error) => {
                return self.refuse(id, format!("an unreadable permission request: {error}"));
            }
        };
        if params.options.is_empty() {
            return self.refuse(id, "a permission request with no options".to_owned());
        }

        let offered = params
            .options
            .iter()
            .map(|option| option.option_id.clone())
            .collect();
        let open = Open {
            id: id.clone(),
            kind: Kind::Permission { offered },
        };
        let Some(number) = self.open(open) else {
            return;
        };
        self.emit(Event::Permission(PermissionRequest {
            number,
            tool_call: params.tool_call,
            options: params.options,
        }));
    }

    /// A question as a form. A URL question, or a form with no fields, is refused as one the
    /// app cannot show: the agent then goes on without an answer.
    fn question(&mut self, id: &Value, params: Option<&RawValue>) {
        let params: ElicitationParams = match read(params) {
            Ok(params) => params,
            Err(error) => return self.refuse(id, format!("an unreadable question: {error}")),
        };

        let has_fields = |schema: &Value| {
            schema["properties"]
                .as_object()
                .is_some_and(|fields| !fields.is_empty())
        };
        let schema = match (params.mode.as_deref(), params.requested_schema) {
            (None | Some("form"), Some(schema)) if has_fields(&schema) => schema,
            (Some("url"), _) => {
                return self.refuse(id, "a URL question, which Postil cannot show".to_owned());
            }
            (mode, _) => {
                let mode = mode.unwrap_or("form");

                return self.refuse(id, format!("a {mode} question with no form fields"));
            }
        };

        let open = Open {
            id: id.clone(),
            kind: Kind::Question,
        };
        let Some(number) = self.open(open) else {
            return;
        };
        self.emit(Event::Question(QuestionRequest {
            number,
            message: params.message,
            schema,
            tool_call: params.tool_call_id,
        }));
    }

    /// Numbers `open` and keeps it until it is answered; `None`, and answered at once as
    /// cancelled, while the turn is being cancelled (the request crossed the cancel on the
    /// wire) or when there is no turn: a kept agent's request between turns belongs to no run,
    /// so no run would show it, and the next turn would wait on an answer nobody can give.
    /// A request whose id is one still open is refused: its answer could not say which of the
    /// two it answers, nor a `$/cancel_request` which it withdraws.
    fn open(&mut self, open: Open) -> Option<usize> {
        let mut state = lock(&self.shared.state);
        if state.cancelling || state.turn.is_none() {
            drop(state);
            self.outbox.send(cancelled(&open).into()).ok();

            return None;
        }

        if state.requests.values().any(|held| held.id == open.id) {
            drop(state);
            let problem = format!("a second request with the open id {}, refused", open.id);
            self.answer(
                &open.id,
                RpcError {
                    code: wire::INVALID_REQUEST,
                    message: problem.clone(),
                },
            );
            self.emit(Event::Unreadable(problem));

            return None;
        }

        let number = state.next_request;
        state.next_request += 1;
        state.requests.insert(number, open);

        Some(number)
    }

    /// Answers a request the app cannot read or serve with an error, and says so in the run.
    fn refuse(&mut self, id: &Value, problem: String) {
        let rpc = RpcError {
            code: wire::INVALID_PARAMS,
            message: problem.clone(),
        };
        self.answer(id, rpc);
        self.emit(Event::Unreadable(problem));
    }

    fn notification(&mut self, method: &str, params: Option<&RawValue>) {
        // Agents send notifications of their own (Grok's `_x.ai/...`, Claude's
        // `_auth/...`); only session updates and withdrawn requests change what the app shows.
        if method == "$/cancel_request" {
            return self.withdraw(params);
        }
        if method == "_x.ai/settings/update" {
            lock(&self.shared.state).settings_updates += 1;

            return;
        }
        if method != "session/update" {
            return;
        }
        lock(&self.shared.state).updates += 1;
        match read::<UpdateParams>(params) {
            Ok(UpdateParams {
                update: SessionUpdate::Other,
                ..
            }) => {}
            Ok(UpdateParams {
                session_id,
                update: SessionUpdate::CurrentModeUpdate { current_mode_id },
            }) => self.mode_reported(session_id.as_deref(), current_mode_id, None),
            Ok(UpdateParams {
                session_id,
                update: SessionUpdate::ConfigOptionUpdate { config_options },
            }) => self.mode_reported(session_id.as_deref(), None, Some(&config_options)),
            Ok(UpdateParams {
                update: SessionUpdate::AvailableCommandsUpdate { available_commands },
                ..
            }) => {
                lock(&self.shared.state).available_commands = Some(available_commands);
                self.shared.commands_ready.notify_all();
            }
            // A turn's updates come before its reply (ACP): one between turns belongs to no
            // run, and the next run, started meanwhile, would show it as its own. So does one
            // that cannot be read, as a reopened session's replay can hold.
            update => {
                if lock(&self.shared.state).turn.is_none() {
                    return;
                }
                match update {
                    Ok(params) => self.emit(Event::Update(params.update)),
                    Err(error) => self.emit(Event::Unreadable(format!(
                        "an unreadable session update: {error}"
                    ))),
                }
            }
        }
    }

    /// The agent said session `session` (`None`: it did not say which) is now in mode `mode`,
    /// or has settings `options`: followed for the session Postil keeps asking, and a mode
    /// that does not ask is put back at once ([`State::keep_asking`]), between turns too.
    fn mode_reported(
        &mut self,
        session: Option<&str>,
        mode: Option<String>,
        options: Option<&[Value]>,
    ) {
        let refused = {
            let mut state = lock(&self.shared.state);
            let Some(guard) = state.guard.as_mut() else {
                return;
            };
            if session.is_some_and(|session| session != guard.session) {
                return;
            }
            let reported = match (options, &guard.mode.setter) {
                (None, _) => mode,
                (Some(options), ModeSetter::Config(id)) => wire::mode_config(options)
                    .filter(|(select, _, _)| select == id)
                    .and_then(|(_, current, _)| current),
                // Its settings hold no mode: its modes say it.
                (Some(_), ModeSetter::SetMode) => None,
            };
            let Some(reported) = reported else {
                return;
            };
            guard.mode.current = Some(reported);
            state.keep_asking(&self.outbox, false)
        };
        if refused.is_some() {
            self.stop_for_mode();
        }
    }

    /// The agent answered the request that put its session's mode back
    /// ([`State::keep_asking`]) with `result` or `error`. A refusal, or a reply whose mode
    /// select is on another mode, has the agent prompted no more and its turn stopped
    /// ([`Self::stop_for_mode`]). A confirmation sends the prompt held for it
    /// ([`State::held_prompt`]), or ends its turn as cancelled when the app cancelled it
    /// meanwhile.
    fn mode_put_back(&mut self, result: Option<&RawValue>, error: Option<RpcError>) {
        let mut cancelled = false;
        let refused = {
            let mut state = lock(&self.shared.state);
            let Some(guard) = state.guard.as_mut() else {
                return;
            };
            let wanted = guard.mode.wanted;
            let problem = match (error, &guard.mode.setter) {
                (Some(error), _) => Some(format!(
                    "it refused to go back to the permission mode {wanted}: {} ({})",
                    error.message, error.code
                )),
                (None, ModeSetter::Config(_)) => match read::<SetConfigOptionResult>(result) {
                    Ok(reply) => mode_refused(&reply.config_options, wanted),
                    Err(error) => Some(format!(
                        "its reply to putting back the permission mode {wanted} cannot be \
                         read: {error}"
                    )),
                },
                (None, ModeSetter::SetMode) => None,
            };
            match problem {
                None => {
                    guard.mode.current = Some(wanted.to_owned());
                    // It may have said it left the mode again while the reply was on its way.
                    let refused = state.keep_asking(&self.outbox, false);
                    // Not once the watch gave up on the reply and stops the agent.
                    let settled = !state.restoring() && state.mode_refusal().is_none();
                    if refused.is_none()
                        && settled
                        && let Some(line) = state.held_prompt.take()
                    {
                        self.shared.mode_settled.notify_all();
                        if state.cancelling {
                            state.turn = None;
                            state.cancelling = false;
                            cancelled = true;
                        } else {
                            // Under the lock, as `Agent::prompt` sends it, so no cancel goes
                            // ahead of it.
                            drop(self.outbox.send(Outgoing::new(line, Line::Prompt)));
                        }
                    }
                    refused
                }
                Some(problem) => state.refuse_mode(problem),
            }
        };
        if cancelled {
            self.emit(Event::TurnEnded(TurnEnd::CANCELLED));
        }
        if refused.is_some() {
            self.stop_for_mode();
        }
    }

    /// Stops the turn of an agent that would no longer ask ([`Guard`]), as [`Agent::cancel`]
    /// does: `session/cancel`, and each open request answered as cancelled and told the run
    /// as withdrawn. The turn then ends failed, saying why. A turn whose prompt was held for
    /// the mode's reply ([`State::held_prompt`]) ends failed at once, the prompt unsent.
    /// Nothing between turns: the next prompt is refused.
    fn stop_for_mode(&mut self) {
        let open = {
            let mut state = lock(&self.shared.state);
            if state.turn.is_some() && state.held_prompt.take().is_some() {
                state.turn = None;
                state.cancelling = false;
                self.shared.mode_settled.notify_all();
                let why = state.mode_refusal();
                drop(state);
                return self.emit(Event::TurnEnded(TurnEnd::Failed(unprompted(
                    why.as_deref(),
                ))));
            }
            if state.turn.is_none() || state.cancelling {
                return;
            }
            let Some(session) = state.guard.as_ref().map(|guard| guard.session.clone()) else {
                return;
            };
            state.cancelling = true;
            let open = std::mem::take(&mut state.requests);
            let params = CancelParams {
                session_id: &session,
            };
            drop(self.outbox.send(Outgoing::new(
                notification("session/cancel", &params),
                Line::Unanswered,
            )));
            for request in open.values() {
                drop(
                    self.outbox
                        .send(Outgoing::new(cancelled(request), Line::Reply)),
                );
            }
            open
        };
        for number in open.into_keys() {
            self.emit(Event::Withdrawn { number });
        }
    }

    /// Closes the open request the agent withdrew, and answers it as a cancel: ACP's
    /// cancellation rule asks for a reply to the original request all the same. One already
    /// answered, or not the app's to answer, is ignored.
    fn withdraw(&mut self, params: Option<&RawValue>) {
        let request_id = match read::<CancelRequestParams>(params) {
            Ok(params) => params.request_id,
            Err(error) => {
                let problem = format!("an unreadable $/cancel_request: {error}");
                return self.emit(Event::Unreadable(problem));
            }
        };
        let closed = {
            let mut state = lock(&self.shared.state);
            let found = state
                .requests
                .iter()
                .find_map(|(number, open)| (open.id == request_id).then_some(*number));
            found.and_then(|number| state.requests.remove_entry(&number))
        };
        if let Some((number, open)) = closed {
            drop(self.outbox.send(cancelled(&open).into()));
            self.emit(Event::Withdrawn { number });
        }
    }

    fn answer(&self, id: &Value, error: RpcError) {
        let line = response::<()>(id, Outcome::Error(error));
        // A reply between turns is one no turn waits on: it may cross the next prompt on the
        // wire, as a line that gets no answer does. Decided here, as it is queued: the next
        // prompt may set its turn before the writer gets to the reply.
        let kind = if lock(&self.shared.state).turn.is_some() {
            Line::Reply
        } else {
            Line::Unanswered
        };
        // Fails only once the writer is gone, when the agent has exited and the reader is
        // about to see the end of its output.
        drop(self.outbox.send(Outgoing::new(line, kind)));
    }

    /// Delivers an event, unless the agent was dropped.
    fn emit(&mut self, event: Event) {
        if !lock(&self.shared.state).closed {
            (self.on_event)(event);
        }
    }
}

/// The writer thread: sends each queued line, until the agent stops reading or every sender of its
/// queue is gone: the [`Process`]'s, and the reader's, which answers the agent's requests, so it
/// ends once the agent's output does. An agent that stops reading is noticed at the first write
/// after its input is closed: a write made while it is still closing is taken into the pipe, and
/// its turn then waits for the next one, such as the cancel of Stop.
#[derive(Debug)]
struct Writer {
    shared: Arc<Shared>,
    /// Ends the agent when a write fails.
    stopper: Stopper,
}

impl Writer {
    fn run(self, stdin: ChildStdin, lines: &Receiver<Outgoing>) {
        if crate::panics::catch(|| self.write_all(stdin, lines)).is_err() {
            self.give_up();
        }
    }

    fn write_all(&self, mut stdin: ChildStdin, lines: &Receiver<Outgoing>) {
        for Outgoing { line, kind } in lines {
            // Before the write: the agent cannot answer a message it has not been sent.
            lock(&self.shared.state).wrote(kind);
            let written = stdin
                .write_all(line.as_bytes())
                .and_then(|()| stdin.write_all(b"\n"))
                .and_then(|()| stdin.flush());
            if written.is_err() {
                return self.give_up();
            }
        }
    }

    /// The agent stopped reading, and may run on: no prompt, answer or cancel can reach it
    /// any more. It is marked gone at once, so it is not alive and a prompt, or any message
    /// sent, fails as exited; then it is ended, so its output ends and the reader reports the
    /// exit, which also ends a turn that waited on a reply the agent never saw. No test
    /// covers the early mark alone: the reader marks the agent gone too once its output
    /// ends, milliseconds later.
    fn give_up(&self) {
        lock(&self.shared.state).gone = true;
        self.shared.commands_ready.notify_all();
        self.stopper.stop();
    }
}

/// The stderr thread: keeps the last [`STDERR_TAIL`] bytes. Reading also keeps the agent
/// from blocking on a full pipe.
fn keep_tail(mut stderr: impl Read, tail: &Mutex<Vec<u8>>) {
    let mut buffer = [0; 4096];
    loop {
        let read = match stderr.read(&mut buffer) {
            Ok(0) => return,
            Ok(read) => read,
            // A signal cut the read short: stopping here would leave the pipe unread, and an
            // agent that fills it blocks.
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        let mut tail = lock(tail);
        tail.extend_from_slice(&buffer[..read]);
        let excess = tail.len().saturating_sub(STDERR_TAIL);
        tail.drain(..excess);
    }
}

fn tail_text(tail: &[u8]) -> String {
    String::from_utf8_lossy(tail).trim().to_owned()
}

fn spawn_thread(name: &str, run: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(run)
        .map(drop)
}

fn request<P: Serialize>(id: u64, method: &str, params: &P) -> String {
    let request = Request {
        jsonrpc: "2.0",
        id,
        method,
        params,
    };
    serde_json::to_string(&request).expect("the app's own messages serialize")
}

fn notification<P: Serialize>(method: &str, params: &P) -> String {
    let notification = Notification {
        jsonrpc: "2.0",
        method,
        params,
    };
    serde_json::to_string(&notification).expect("the app's own messages serialize")
}

fn response<R: Serialize>(id: &Value, outcome: Outcome<R>) -> String {
    let response = Response {
        jsonrpc: "2.0",
        id,
        outcome,
    };
    serde_json::to_string(&response).expect("the app's own messages serialize")
}

/// Reads `raw`, a message's `params` or `result`, as a `T`; a missing one reads as `null`.
fn read<T: DeserializeOwned>(raw: Option<&RawValue>) -> serde_json::Result<T> {
    serde_json::from_str(raw.map_or("null", RawValue::get))
}

fn unreadable(line: &str, error: &serde_json::Error) -> String {
    format!("a line that is not JSON-RPC ({error}): {}", excerpt(line))
}

/// The start of a line, for an error message: an agent's line can be megabytes.
fn excerpt(line: &str) -> String {
    const LIMIT: usize = 200;
    let line = line.trim();
    match line.char_indices().nth(LIMIT) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests;
