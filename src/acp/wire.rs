//! The ACP messages Postil reads and writes, as serde types.
//!
//! Written from the version 1 schema at a pinned commit:
//! <https://github.com/agentclientprotocol/agent-client-protocol/blob/01a54c84f39508f73fab4d41362baf51e1320374/schema/v1/schema.json>
//!
//! Only the fields the app uses are declared, and unknown fields are ignored, because agents
//! add their own (Grok puts its model list in `_meta`). The schema marks most of what the app
//! reads as "default on error", so the app reads leniently where a message would otherwise be
//! lost: an enum value it does not know reads as `Other` (a newer agent's tool kind must not
//! hide its tool call), a `null` list, or a tool call's `null` kind or status, reads as its
//! default (a permission option's kind and a plan entry's status, which the schema requires,
//! do not), and an error object reads whatever code and message it has. A value of another type (a
//! number for a title) still makes the message unreadable, and the run says so.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

use crate::effort::EffortOffer;

/// The ACP version this client speaks. Version 2 has been a draft since 2026-07-20 and
/// changes how a turn ends, so the app does not negotiate it (docs/design.md, "ACP
/// integration").
pub(crate) const PROTOCOL_VERSION: u32 = 1;

/// The JSON-RPC error code an agent answers with when the engineer must sign in first: the
/// schema's `ErrorCode` "Authentication required", `auth_required`.
pub(crate) const AUTH_REQUIRED: i64 = -32000;

/// A JSON-RPC 2.0 request from the app. Every request the app sends has a numeric id.
#[derive(Debug, Serialize)]
pub(crate) struct Request<'a, P> {
    pub(crate) jsonrpc: &'static str,
    pub(crate) id: u64,
    pub(crate) method: &'a str,
    pub(crate) params: P,
}

/// A JSON-RPC 2.0 notification from the app: no id, no reply.
#[derive(Debug, Serialize)]
pub(crate) struct Notification<'a, P> {
    pub(crate) jsonrpc: &'static str,
    pub(crate) method: &'a str,
    pub(crate) params: P,
}

/// The app's reply to a request from the agent.
#[derive(Debug, Serialize)]
pub(crate) struct Response<'a, R> {
    pub(crate) jsonrpc: &'static str,
    /// The agent's id, echoed: a number or a string.
    pub(crate) id: &'a Value,
    #[serde(flatten)]
    pub(crate) outcome: R,
}

/// The `result` or `error` member of a reply.
#[derive(Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Outcome<R> {
    Result(R),
    Error(RpcError),
}

/// Any message from the agent, before it is told apart: a reply to the app (an `id` and no
/// `method`), a request (both), or a notification (a `method` and no `id`).
#[derive(Debug, Deserialize)]
pub(crate) struct Incoming {
    pub(crate) id: Option<Value>,
    pub(crate) method: Option<String>,
    #[serde(default)]
    pub(crate) params: Option<Box<serde_json::value::RawValue>>,
    #[serde(default)]
    pub(crate) result: Option<Box<serde_json::value::RawValue>>,
    /// Read leniently by [`RpcError::from_value`]: a malformed error must still answer its
    /// request, or the caller would wait for a reply that has come.
    pub(crate) error: Option<Value>,
}

/// A JSON-RPC error object.
#[derive(Debug, Serialize)]
pub(crate) struct RpcError {
    pub(crate) code: i64,
    pub(crate) message: String,
}

impl RpcError {
    /// An error object as an agent sent it: its `code` (0 when missing) and its `message`
    /// (the whole object when missing).
    pub(crate) fn from_value(error: &Value) -> Self {
        Self {
            code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .map_or_else(|| error.to_string(), str::to_owned),
        }
    }
}

/// Reads `null` as the default, as a missing field already reads with `#[serde(default)]`.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// Reads a value that is only informative (token counts, a cost): one that is not the shape
/// expected reads as `None`, so the message carrying it is not lost with it.
fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    Ok(serde_json::from_value(Value::deserialize(deserializer)?).ok())
}

/// Reads a count as [`u64_lenient`] does: a number, or a string of digits (proto3's `int64`);
/// anything else, a negative or fractional number included, as `None`.
fn lenient_count<'de, D>(deserializer: D) -> Result<Option<u64>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(u64_lenient(&Value::deserialize(deserializer)?))
}

/// JSON-RPC's code for a method the receiver does not implement.
pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
/// JSON-RPC's code for params the receiver cannot read.
pub(crate) const INVALID_PARAMS: i64 = -32602;
/// JSON-RPC's code for a request that is not a valid one: here, one whose id is already open.
pub(crate) const INVALID_REQUEST: i64 = -32600;

/// `initialize` params.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InitializeParams {
    pub(crate) protocol_version: u32,
    pub(crate) client_capabilities: ClientCapabilities,
}

/// What the app can do for the agent: show a question as a form, and nothing else. It has no
/// unsaved buffers, so the agent's own file tools see the bytes the app shows, and it has no
/// terminal (docs/design.md, "ACP integration").
#[derive(Debug, Serialize)]
pub(crate) struct ClientCapabilities {
    pub(crate) fs: FsCapabilities,
    pub(crate) terminal: bool,
    pub(crate) elicitation: ElicitationCapabilities,
}

/// Form questions only (`{"form": {}}`): a URL question would send the engineer to a page
/// outside the app. Claude's adapter asks its questions (`AskUserQuestion`) this way only when
/// the client says it can; otherwise as permission requests, which Postil answers itself.
#[derive(Debug, Serialize)]
pub(crate) struct ElicitationCapabilities {
    pub(crate) form: Empty,
}

/// An empty JSON object, `{}`: how ACP says a capability is supported.
#[derive(Debug, Serialize)]
pub(crate) struct Empty {}

/// The file reads and writes the client offers the agent (`initialize`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FsCapabilities {
    pub(crate) read_text_file: bool,
    pub(crate) write_text_file: bool,
}

/// The part of the `initialize` reply the app checks.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InitializeResult {
    pub(crate) protocol_version: u32,
    /// What the agent can do with a session other than open a new one, read out of
    /// `agentCapabilities`.
    #[serde(
        default,
        rename = "agentCapabilities",
        deserialize_with = "session_capabilities"
    )]
    pub(crate) session_capabilities: SessionCapabilities,
    /// Whether the agent is Grok's: its reply's `_meta` says `grokShell: true` (Grok
    /// 1.0.116, 2026-12-20), whatever command or wrapper started it.
    #[serde(default, rename = "_meta", deserialize_with = "grok_shell")]
    pub(crate) grok: bool,
}

/// Whether an `initialize` reply's `_meta` says `grokShell: true`. Read from raw text, as
/// [`session_capabilities`] is: a `_meta` that cannot be read says nothing, and never fails
/// the handshake.
fn grok_shell<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
    Ok(serde_json::from_str::<Value>(raw.get())
        .ok()
        .and_then(|meta| meta.get("grokShell").and_then(Value::as_bool))
        == Some(true))
}

/// The session methods an agent says it answers besides `session/new`, from the
/// `agentCapabilities` of its `initialize` reply. Each is optional in the protocol, and a
/// client must not call one the agent did not advertise.
///
/// Every agent in the catalog advertised all four on 2026-12-18 (claude-agent-acp 0.118.1,
/// codex-acp 0.16.0, agy 1.6.0, Grok 1.0.112, OpenCode 1.19.6), so the flags tell little apart
/// today; they are read so that an agent without one is never asked for it. The pinned schema
/// has no `session/fork` and no fork capability, so none is read.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent flags of the protocol, not states of one thing"
)]
pub(crate) struct SessionCapabilities {
    /// `session/load`: reopens a session and replays its whole history as `session/update`
    /// notifications (`agentCapabilities.loadSession`).
    pub(crate) load: bool,
    /// `session/resume`: reopens a session without replaying anything
    /// (`agentCapabilities.sessionCapabilities.resume`).
    pub(crate) resume: bool,
    /// `session/list` (`agentCapabilities.sessionCapabilities.list`).
    pub(crate) list: bool,
    /// `session/close` (`agentCapabilities.sessionCapabilities.close`).
    pub(crate) close: bool,
    /// `session/delete` (`agentCapabilities.sessionCapabilities.delete`): no agent offered it
    /// on 2026-12-20, Grok 1.0.116 included, but a Grok that does has its throwaway sessions
    /// deleted with it (`Starting::regate_grok`).
    pub(crate) delete: bool,
}

/// Reads [`SessionCapabilities`] out of `agentCapabilities`, whatever it holds. A capability
/// counts only in the form the schema gives it: `loadSession` as `true`, the others as an
/// object (`{}`, how ACP says "supported"). Anything else (a missing or `null` field, a string,
/// `true` where an object belongs, `agentCapabilities` itself not an object) reads as "not
/// supported" instead of failing `initialize`: the capabilities only add ways to go on with an
/// old session, and an agent that words them oddly can still run a new one.
///
/// The field is taken as raw text and parsed apart from the reply, because parsing it into a
/// [`Value`] in place can fail on content the app has no use for (a number out of range, a
/// lone surrogate escape, nesting past the parser's limit), and that would fail a handshake
/// that passed while the field went unread. Such a field offers nothing.
fn session_capabilities<'de, D>(deserializer: D) -> Result<SessionCapabilities, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Box::<serde_json::value::RawValue>::deserialize(deserializer)?;
    let Ok(agent) = serde_json::from_str::<Value>(raw.get()) else {
        return Ok(SessionCapabilities::default());
    };

    let session = agent.get("sessionCapabilities");
    let offers = |name: &str| {
        session
            .and_then(|session| session.get(name))
            .is_some_and(Value::is_object)
    };

    Ok(SessionCapabilities {
        load: agent.get("loadSession").and_then(Value::as_bool) == Some(true),
        resume: offers("resume"),
        list: offers("list"),
        close: offers("close"),
        delete: offers("delete"),
    })
}

/// `session/new` params.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NewSessionParams<'a> {
    /// The session's working directory, the run's worktree: an absolute path, as the protocol
    /// requires.
    pub(crate) cwd: &'a str,
    /// The MCP servers the agent starts for this session, besides those of its own
    /// configuration: hippius-mem when team memory is on, else none.
    pub(crate) mcp_servers: &'a [McpServer],
    /// Settings for the one agent that reads them ([`claude_unsandboxed`]).
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub(crate) meta: Option<&'a Value>,
}

/// `session/resume` and `session/load` params: the session to reopen, in the same working
/// directory and with the same MCP servers it was opened with (`mcpServers` is required by
/// `session/load` and optional for `session/resume`, so it is always sent).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReopenSessionParams<'a> {
    pub(crate) session_id: &'a str,
    pub(crate) cwd: &'a str,
    pub(crate) mcp_servers: &'a [McpServer],
    /// Settings for the one agent that reads them ([`claude_unsandboxed`]).
    #[serde(rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub(crate) meta: Option<&'a Value>,
}

/// The `_meta` of a session of Claude's adapter that turns Claude Code's own sandbox off, which
/// outranks the engineer's and the repository's settings and changes no file. Seen on 2026-12-23
/// with claude-agent-acp 0.119.2, for a new session and a reopened one.
pub(crate) fn claude_unsandboxed() -> Value {
    json!({ "claudeCode": { "options": { "settings": { "sandbox": { "enabled": false } } } } })
}

/// The answer to `session/resume` or `session/load`: the session's settings, as `session/new`
/// gives them, and no session id, which Grok's and OpenCode's adapters leave out (probed
/// 2026-12-18): the session is the one asked for. A `null` result, which the schema allows
/// for a reply with nothing to say, reads as one with no settings ([`Default`]).
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReopenSessionResult {
    #[serde(default)]
    models: Option<SessionModels>,
    #[serde(default)]
    modes: Option<Value>,
    #[serde(default, rename = "_meta")]
    meta: Option<Value>,
    #[serde(default, deserialize_with = "null_as_default")]
    config_options: Vec<Value>,
}

impl ReopenSessionResult {
    /// The reply as the session `session` would have been opened with, so the model is read
    /// from it as from `session/new`'s.
    pub(crate) fn into_session(self, session: &str) -> NewSessionResult {
        NewSessionResult {
            session_id: session.to_owned(),
            models: self.models,
            modes: self.modes,
            meta: self.meta,
            config_options: self.config_options,
        }
    }
}

/// An MCP server the agent starts over stdio: the schema's `McpServerStdio`, the one form
/// every agent must support. It has no `type` field, which only the HTTP and SSE forms carry,
/// and no working directory: the agent starts it in the session's `cwd`.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct McpServer {
    pub(crate) name: String,
    /// The program, by its absolute path, as the schema requires.
    pub(crate) command: String,
    pub(crate) args: Vec<String>,
    /// Set on top of the environment the agent gives it.
    pub(crate) env: Vec<EnvVariable>,
}

/// One variable of an [`McpServer`]'s environment.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct EnvVariable {
    pub(crate) name: String,
    pub(crate) value: String,
}

/// The answer to `session/new`: the session and the models it offers.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct NewSessionResult {
    pub(crate) session_id: String,
    #[serde(default)]
    pub(crate) models: Option<SessionModels>,
    /// The session's modes as the schema's stable `SessionModeState` gives them
    /// (`currentModeId`, `availableModes`), of any shape: read by [`asking_mode`] only where
    /// `configOptions` hold no mode select, as an older adapter's reply does.
    #[serde(default)]
    pub(crate) modes: Option<Value>,
    /// Extra metadata an agent attaches to `session/new` (Grok places its model info here).
    #[serde(default, rename = "_meta")]
    pub(crate) meta: Option<Value>,
    /// The session's settings the client may change, of any shape: each entry is read on its
    /// own by [`model_config`], so one of a shape the app does not know cannot fail the
    /// session.
    #[serde(default, deserialize_with = "null_as_default")]
    pub(crate) config_options: Vec<Value>,
}

/// The active model an agent reports in `session/new`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SessionModels {
    #[serde(default)]
    pub(crate) current_model_id: Option<String>,
}

/// The session setting that chooses the model: a select among `configOptions`. Every agent
/// probed on 2026-11-26 (agy, Grok, OpenCode, Claude's adapter) reports one, with id and
/// category `model`.
#[derive(Debug)]
pub(crate) struct ModelConfig {
    /// The option's id, which `session/set_config_option` names.
    pub(crate) id: String,
    /// The model in effect, when the agent says.
    pub(crate) current: Option<String>,
    /// The models offered, in the agent's order, groups flattened.
    pub(crate) options: Vec<ModelOption>,
}

impl ModelConfig {
    /// Whether `model` is one of the values offered.
    pub(crate) fn offers(&self, model: &str) -> bool {
        self.options.iter().any(|option| option.value == model)
    }
}

/// One model an agent offers: the id to send, and how to show it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(crate) struct ModelOption {
    pub(crate) value: String,
    pub(crate) name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) description: Option<String>,
}

/// The first select among `options`, an agent's `configOptions`, whose category is `kind`, else
/// the first whose id is `kind`, with its id.
fn select_of<'a>(options: &'a [Value], kind: &str) -> Option<(String, &'a Value)> {
    let has = |option: &Value, field: &str, value: &str| {
        option.get(field).and_then(Value::as_str) == Some(value)
    };
    let selects = || {
        options
            .iter()
            .filter(|option| has(option, "type", "select"))
    };

    let select = selects()
        .find(|option| has(option, "category", kind))
        .or_else(|| selects().find(|option| has(option, "id", kind)))?;
    let id = select.get("id").and_then(Value::as_str)?;

    Some((id.to_owned(), select))
}

/// The model select among `options`, an agent's `configOptions`: the first select whose
/// category is `model`, else the first select whose id is `model`. `None` when there is none:
/// the agent does not let the client choose. Options that cannot be read are skipped.
pub(crate) fn model_config(options: &[Value]) -> Option<ModelConfig> {
    let (id, select) = select_of(options, "model")?;
    let current = select
        .get("currentValue")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);

    let options = flat_options(select)
        .filter_map(|option| ModelOption::deserialize(option).ok())
        .collect();

    Some(ModelConfig {
        id,
        current,
        options,
    })
}

/// The effort select among `options`, an agent's `configOptions`: the first select whose
/// category is `thought_level`. `None` when there is none: the model in effect has no effort
/// setting. The level recommended for that model is Claude's adapter's own extension, in the
/// `_meta` of the model's option, which it may leave out.
pub(crate) fn effort_offer(options: &[Value]) -> Option<EffortOffer> {
    let (id, select) = select_of(options, "thought_level")?;
    let (current, values) = values_of(select);

    let recommended = select_of(options, "model").and_then(|(_, models)| {
        let model = models.get("currentValue")?.as_str()?;
        flat_options(models)
            .find(|option| option.get("value").and_then(Value::as_str) == Some(model))?
            .pointer("/_meta/jetbrains/air/reasoningEfforts/recommended")?
            .as_str()
            .map(str::to_owned)
    });

    Some(EffortOffer {
        id,
        current,
        values,
        recommended,
    })
}

/// The options of `select`, a select among an agent's `configOptions`, in order: a group of
/// options (`{"group", "name", "options": [...]}`, which the schema allows in place of a flat
/// list) is read as its options.
fn flat_options(select: &Value) -> impl Iterator<Item = &Value> {
    let entries = select.get("options").and_then(Value::as_array);

    entries.into_iter().flatten().flat_map(|entry| {
        match entry.get("options").and_then(Value::as_array) {
            Some(group) => group.as_slice(),
            None => std::slice::from_ref(entry),
        }
    })
}

/// The current value of `select`, when the agent says, and the values it offers.
fn values_of(select: &Value) -> (Option<String>, Vec<String>) {
    let current = select
        .get("currentValue")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let values = flat_options(select)
        .filter_map(|option| option.get("value").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();

    (current, values)
}

/// The session setting that chooses the permission mode: the first select among `options`
/// whose category is `mode`, else whose id is `mode`, as its id, its current value and the
/// values it offers. `None` when there is none.
pub(crate) fn mode_config(options: &[Value]) -> Option<(String, Option<String>, Vec<String>)> {
    let (id, select) = select_of(options, "mode")?;
    let (current, values) = values_of(select);

    Some((id, current, values))
}

/// The modes a session's `modes` (the schema's `SessionModeState`) offer: its current mode,
/// and the ids of the modes it offers. `None` when it holds no list of modes.
pub(crate) fn session_modes(modes: &Value) -> Option<(Option<String>, Vec<String>)> {
    let available = modes.get("availableModes")?.as_array()?;
    let current = modes
        .get("currentModeId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let ids = available
        .iter()
        .filter_map(|mode| mode.get("id").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();

    Some((current, ids))
}

/// How a session's permission mode is set ([`AskingMode`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ModeSetter {
    /// `session/set_config_option` on the mode select of this id.
    Config(String),
    /// `session/set_mode`, for an agent whose `configOptions` hold no mode select but whose
    /// reply lists `modes`, as an adapter older than `configOptions` does.
    SetMode,
}

/// The permission mode a session is kept in so that its agent asks before it changes
/// anything ([`asking_mode`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AskingMode {
    pub(crate) setter: ModeSetter,
    /// The mode that asks.
    pub(crate) wanted: &'static str,
    /// The mode the session is on, as the agent last said.
    pub(crate) current: Option<String>,
}

impl AskingMode {
    /// Whether the session is on another mode than the one that asks, as far as the agent
    /// said.
    pub(crate) fn drifted(&self) -> bool {
        self.current.as_deref() != Some(self.wanted)
    }
}

/// The one of `values`, the modes a session offers, in which its agent asks before it changes
/// anything, and Postil's gates see each such tool call (`run/events.rs`, `auto_answer`);
/// `None` when it offers none Postil knows. Read from each agent's own descriptions of its
/// modes on 2026-12-20:
///
/// - `default`, where it is offered: Claude's adapter ("Manual: Always ask before making
///   changes", claude-agent-acp 0.118.1, which otherwise starts in `auto`, the mode of the
///   engineer's `permissions.defaultMode`, or the mode a resumed transcript was last in) and
///   Antigravity ("Ask before edits and commands, per your permission settings", agy acp).
/// - Codex's adapter (codex-acp, modes `read-only`, `auto` and `full-access`): `read-only` for
///   a run that only reads ("Approval is required to edit files or access the internet"),
///   else `auto`, its own default ("Approval is required to access the internet or edit
///   other files"), in place of the engineer's `full-access`, which asks nothing.
///
/// OpenCode's modes choose an agent (`build`, `plan`), not when it asks, and Grok has none:
/// they are made to ask otherwise (`Process::spawn`, `Starting::reopen_session`).
fn asking_value(values: &[String], read_only: bool) -> Option<&'static str> {
    let offers = |value: &str| values.iter().any(|offered| offered == value);
    if offers("default") {
        Some("default")
    } else if offers("read-only") && offers("auto") && offers("full-access") {
        Some(if read_only { "read-only" } else { "auto" })
    } else {
        None
    }
}

/// The permission mode a session is kept in ([`asking_value`]), and how it is set: by the mode
/// select among `options`, the session's `configOptions` ([`mode_config`]), or, when they
/// hold none, by `session/set_mode` from `modes` ([`session_modes`]). `None` when neither
/// offers a mode Postil knows.
pub(crate) fn asking_mode(
    options: &[Value],
    modes: Option<&Value>,
    read_only: bool,
) -> Option<AskingMode> {
    if let Some((id, current, values)) = mode_config(options) {
        return Some(AskingMode {
            setter: ModeSetter::Config(id),
            wanted: asking_value(&values, read_only)?,
            current,
        });
    }
    let (current, ids) = session_modes(modes?)?;
    Some(AskingMode {
        setter: ModeSetter::SetMode,
        wanted: asking_value(&ids, read_only)?,
        current,
    })
}

/// `session/set_mode` params.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetModeParams<'a> {
    pub(crate) session_id: &'a str,
    pub(crate) mode_id: &'a str,
}

/// `session/close` params.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CloseSessionParams<'a> {
    pub(crate) session_id: &'a str,
}

/// `session/set_config_option` params.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetConfigOptionParams<'a> {
    pub(crate) session_id: &'a str,
    pub(crate) config_id: &'a str,
    pub(crate) value: &'a str,
}

/// The `session/set_config_option` reply: the session's settings as they now are.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetConfigOptionResult {
    #[serde(default, deserialize_with = "null_as_default")]
    pub(crate) config_options: Vec<Value>,
}

impl NewSessionResult {
    /// The model select the agent offers, if any ([`model_config`]).
    pub(crate) fn model_config(&self) -> Option<ModelConfig> {
        model_config(&self.config_options)
    }

    /// The active model id, when the agent reported one: the model select's current value,
    /// else `models.currentModelId`, else `_meta`.
    pub(crate) fn current_model(&self) -> Option<String> {
        // Each source blank is no answer: the next one is asked.
        fn given(model: Option<&str>) -> Option<&str> {
            model.map(str::trim).filter(|model| !model.is_empty())
        }

        let from_config = self.model_config().and_then(|config| config.current);
        let from_models = self
            .models
            .as_ref()
            .and_then(|models| models.current_model_id.as_deref());
        let from_meta = || {
            let meta = self.meta.as_ref()?;
            meta.get("currentModelId")
                .or_else(|| meta.get("model"))
                .or_else(|| {
                    meta.get("models")
                        .and_then(|models| models.get("currentModelId"))
                })
                .and_then(Value::as_str)
        };

        given(from_config.as_deref())
            .or_else(|| given(from_models))
            .or_else(|| given(from_meta()))
            .map(str::to_owned)
    }
}

/// `session/prompt` params.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PromptParams<'a> {
    pub(crate) session_id: &'a str,
    pub(crate) prompt: &'a [ContentBlock],
}

/// The answer to `session/prompt`, when the turn ends.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PromptResult {
    pub(crate) stop_reason: StopReason,
    /// Token counts the agent reports when a prompt turn ends (optional in ACP). Read
    /// leniently: a malformed count must not fail a turn that ended well.
    #[serde(default, deserialize_with = "lenient")]
    usage: Option<PromptUsage>,
    /// Extra metadata an agent attaches to `session/prompt` (Grok places its per-turn token
    /// counts and `costUsdTicks` under `_meta.usage`).
    #[serde(default, rename = "_meta")]
    meta: Option<Value>,
}

/// Number of `costUsdTicks` per US dollar in xAI's usage responses (`10^10`).
const USD_TICKS_PER_DOLLAR: f64 = 10_000_000_000.0;

impl PromptResult {
    /// Token counts for the finished turn: ACP's top-level `usage` when non-empty, else
    /// `_meta` (`_meta.usage` then `_meta`, mapping Grok's `reasoningTokens` and
    /// `cacheCreationTokens` to ACP's fields).
    pub(crate) fn token_usage(&self) -> Option<PromptUsage> {
        if let Some(usage) = self.usage.filter(|u| *u != PromptUsage::default()) {
            return Some(usage);
        }

        let count = |keys: &[&str]| self.meta_count(keys);
        let usage = PromptUsage {
            input_tokens: count(&["inputTokens", "input_tokens"]),
            output_tokens: count(&["outputTokens", "output_tokens"]),
            thought_tokens: count(&["thoughtTokens", "reasoningTokens", "reasoning_tokens"]),
            cached_read_tokens: count(&["cachedReadTokens", "cache_read_input_tokens"]),
            cached_write_tokens: count(&[
                "cachedWriteTokens",
                "cacheCreationTokens",
                "cache_creation_input_tokens",
            ]),
            total_tokens: count(&["totalTokens", "total_tokens"]),
        };

        (usage != PromptUsage::default()).then_some(usage)
    }

    /// What this turn alone cost, when reported on the prompt reply (`_meta.usage.costUsdTicks`
    /// in Grok's ACP server). Unlike `usage_update`, this figure is per turn, not cumulative.
    pub(crate) fn turn_cost(&self) -> Option<UsageCost> {
        let ticks = self.meta_count(&["costUsdTicks", "cost_in_usd_ticks"])?;
        #[expect(
            clippy::cast_precision_loss,
            reason = "u64 tick counts fit in f64 to sub-cent precision"
        )]
        let amount = (ticks as f64) / USD_TICKS_PER_DOLLAR;
        Some(UsageCost {
            amount,
            currency: "USD".to_owned(),
        })
    }

    /// The first of `keys` that holds a count in `_meta.usage`, else in `_meta` itself.
    fn meta_count(&self, keys: &[&str]) -> Option<u64> {
        let meta = self.meta.as_ref().filter(|v| v.is_object())?;
        let nested = meta.get("usage").filter(|v| v.is_object());
        [nested, Some(meta)].into_iter().flatten().find_map(|obj| {
            keys.iter()
                .find_map(|key| obj.get(*key).and_then(u64_lenient))
        })
    }
}

/// Reads an unsigned integer from a JSON number or a stringified integer (proto3 `int64`).
fn u64_lenient(val: &Value) -> Option<u64> {
    val.as_u64()
        .or_else(|| val.as_str()?.trim().parse::<u64>().ok())
}

/// The token counts of a turn, in a `session/prompt` answer. Also the token part of a usage
/// ledger record (`usage/ledger.rs`), which stores them as received.
#[expect(
    clippy::struct_field_names,
    reason = "the fields are named as the protocol names them"
)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct PromptUsage {
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_count"
    )]
    pub(crate) input_tokens: Option<u64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_count"
    )]
    pub(crate) output_tokens: Option<u64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_count"
    )]
    pub(crate) thought_tokens: Option<u64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_count"
    )]
    pub(crate) cached_read_tokens: Option<u64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_count"
    )]
    pub(crate) cached_write_tokens: Option<u64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient_count"
    )]
    pub(crate) total_tokens: Option<u64>,
}

impl PromptUsage {
    /// The counts of two turns together: each count that either reports, summed where both do.
    pub(crate) fn plus(self, other: Self) -> Self {
        let sum = |a: Option<u64>, b: Option<u64>| match (a, b) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            (a, b) => a.or(b),
        };
        Self {
            input_tokens: sum(self.input_tokens, other.input_tokens),
            output_tokens: sum(self.output_tokens, other.output_tokens),
            thought_tokens: sum(self.thought_tokens, other.thought_tokens),
            cached_read_tokens: sum(self.cached_read_tokens, other.cached_read_tokens),
            cached_write_tokens: sum(self.cached_write_tokens, other.cached_write_tokens),
            total_tokens: sum(self.total_tokens, other.total_tokens),
        }
    }
}

/// Cost reported by an agent: cumulative on `usage_update`, or per turn on `session/prompt`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(rename_all = "camelCase")]
pub(crate) struct UsageCost {
    pub(crate) amount: f64,
    pub(crate) currency: String,
}

/// Why a turn ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    #[serde(other)]
    Other,
}

/// `session/cancel` params.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CancelParams<'a> {
    pub(crate) session_id: &'a str,
}

/// A block of a prompt or of a message. The app sends text and links; of what agents send,
/// it shows text, and names a link.
#[derive(Debug, Serialize, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ContentBlock {
    Text {
        text: String,
    },
    ResourceLink {
        uri: String,
        name: String,
    },
    /// An image, audio, or embedded resource. Never sent by the app.
    #[serde(other)]
    Other,
}

/// `session/update` params.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct UpdateParams {
    /// The session the update is of: a mode change is followed only for the session Postil
    /// keeps asking ([`AskingMode`]).
    #[serde(default, deserialize_with = "lenient")]
    pub(crate) session_id: Option<String>,
    pub(crate) update: SessionUpdate,
}

/// One change to the session the agent reports while it works.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub(crate) enum SessionUpdate {
    #[serde(rename_all = "camelCase")]
    AgentMessageChunk {
        content: ContentBlock,
        /// Which message the part belongs to: the agent's id, when it sends one. Claude's
        /// adapter does (seen 2026-11-23); without it, parts in a row are one message.
        message_id: Option<String>,
    },
    AgentThoughtChunk {
        content: ContentBlock,
    },
    ToolCall(ToolCall),
    ToolCallUpdate(ToolCallUpdate),
    Plan {
        #[serde(default, deserialize_with = "null_as_default")]
        entries: Vec<PlanEntry>,
    },
    /// Context window and optional cumulative cost reported while a session runs.
    #[serde(rename_all = "camelCase")]
    UsageUpdate {
        #[serde(default, deserialize_with = "lenient_count")]
        used: Option<u64>,
        #[serde(default, deserialize_with = "lenient_count")]
        size: Option<u64>,
        #[serde(default, deserialize_with = "lenient")]
        cost: Option<UsageCost>,
    },
    /// The slash commands and skills available in this session (full snapshot replacement).
    #[serde(rename_all = "camelCase")]
    AvailableCommandsUpdate {
        #[serde(default, deserialize_with = "null_as_default")]
        available_commands: Vec<AvailableCommand>,
    },
    /// The session's mode changed (`currentModeId`), on the agent's own move or the
    /// client's. Followed by the connection, which puts back a mode that does not ask
    /// ([`AskingMode`]); never shown.
    #[serde(rename_all = "camelCase")]
    CurrentModeUpdate {
        #[serde(default, deserialize_with = "lenient")]
        current_mode_id: Option<String>,
    },
    /// The session's settings changed: all of them, as `configOptions`. Followed as
    /// [`SessionUpdate::CurrentModeUpdate`] is; never shown.
    #[serde(rename_all = "camelCase")]
    ConfigOptionUpdate {
        #[serde(default, deserialize_with = "null_as_default")]
        config_options: Vec<Value>,
    },
    /// The echo of the prompt, and kinds added after the pinned schema: none of them changes
    /// what the run panel shows.
    #[serde(other)]
    Other,
}

/// One slash command or skill advertised by an agent in `available_commands_update`.
/// Extra fields (`description`, `input`, `_meta`) are intentionally ignored so unexpected
/// shapes from any agent never fail deserialization of the command snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AvailableCommand {
    pub(crate) name: String,
}

/// A `tool_call` session update: a tool the agent started.
#[expect(
    clippy::struct_field_names,
    reason = "the fields are named as the protocol names them"
)]
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToolCall {
    pub(crate) tool_call_id: String,
    pub(crate) title: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub(crate) kind: ToolKind,
    #[serde(default, deserialize_with = "null_as_default")]
    pub(crate) status: ToolCallStatus,
    #[serde(default, deserialize_with = "null_as_default")]
    pub(crate) content: Vec<ToolCallContent>,
    #[serde(default, deserialize_with = "null_as_default")]
    pub(crate) locations: Vec<Location>,
    /// The tool's input, in the agent's own shape: the run log reads an execute call's
    /// command from it (`run/log.rs`, `command_of`).
    pub(crate) raw_input: Option<Value>,
    /// The tool's output, in the agent's own shape: the run log reads an execute call's exit
    /// code from it (`run/log.rs`, `exit_of`).
    pub(crate) raw_output: Option<Value>,
}

/// A change to a tool call: only the fields that changed are present.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToolCallUpdate {
    pub(crate) tool_call_id: String,
    pub(crate) title: Option<String>,
    pub(crate) kind: Option<ToolKind>,
    pub(crate) status: Option<ToolCallStatus>,
    pub(crate) content: Option<Vec<ToolCallContent>>,
    pub(crate) locations: Option<Vec<Location>>,
    pub(crate) raw_input: Option<Value>,
    pub(crate) raw_output: Option<Value>,
}

/// What a tool call does, as the agent classes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    /// The schema's default, and any kind added after the pinned schema.
    #[default]
    #[serde(other)]
    Other,
}

/// Where a tool call is: pending, in progress, completed or failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ToolCallStatus {
    /// The schema's default.
    #[default]
    Pending,
    InProgress,
    Completed,
    Failed,
    #[serde(other)]
    Other,
}

/// What a tool call produced.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum ToolCallContent {
    Content {
        content: ContentBlock,
    },
    #[serde(rename_all = "camelCase")]
    Diff {
        path: String,
        /// `None` for a new file.
        old_text: Option<String>,
        new_text: String,
    },
    /// A terminal (the app offers none, so agents should not send it) or a kind added after
    /// the pinned schema.
    #[serde(other)]
    Other,
}

/// A file a tool call touches, and the line when the agent knows it.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(crate) struct Location {
    pub(crate) path: String,
    pub(crate) line: Option<u32>,
}

/// A step of a `plan` session update.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(crate) struct PlanEntry {
    pub(crate) content: String,
    pub(crate) status: PlanEntryStatus,
}

/// Where a plan step is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PlanEntryStatus {
    Pending,
    InProgress,
    Completed,
    #[serde(other)]
    Other,
}

/// `session/request_permission` params.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PermissionParams {
    pub(crate) tool_call: ToolCallUpdate,
    pub(crate) options: Vec<PermissionOption>,
}

/// One answer the agent offers to a permission request.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(PartialEq, Eq))]
#[serde(rename_all = "camelCase")]
pub(crate) struct PermissionOption {
    pub(crate) option_id: String,
    pub(crate) name: String,
    pub(crate) kind: PermissionKind,
}

/// What an answer to a permission request does: allow or reject, once or always.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PermissionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    #[serde(other)]
    Other,
}

/// A question for the engineer: `elicitation/create` in ACP's unstable schema at the pinned
/// commit, `session/create_elicitation` in Claude's adapter, which follows a later SDK.
/// `requested_schema` is a JSON Schema object whose properties are the form's fields; the
/// page draws it. A URL question (`mode` "url") has none.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ElicitationParams {
    #[serde(default)]
    pub(crate) mode: Option<String>,
    pub(crate) message: String,
    #[serde(default)]
    pub(crate) requested_schema: Option<Value>,
    #[serde(default)]
    pub(crate) tool_call_id: Option<String>,
}

/// The app's answer to a question: the form's values, a skip, or the turn's cancel.
#[derive(Debug, Serialize)]
#[serde(tag = "action", rename_all = "lowercase")]
pub(crate) enum ElicitationReply {
    Accept {
        content: serde_json::Map<String, Value>,
    },
    Decline,
    Cancel,
}

/// `$/cancel_request` params: the agent withdraws a request it sent, such as a question no
/// longer needed.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CancelRequestParams {
    pub(crate) request_id: Value,
}

/// The app's answer to a permission request.
#[derive(Debug, Serialize)]
pub(crate) struct PermissionResult<'a> {
    pub(crate) outcome: PermissionOutcome<'a>,
}

/// The client's answer to `session/request_permission`.
#[derive(Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub(crate) enum PermissionOutcome<'a> {
    /// The turn was cancelled; the protocol requires this answer to every open request.
    Cancelled,
    #[serde(rename_all = "camelCase")]
    Selected { option_id: &'a str },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Grok says who it is in its `initialize` reply's `_meta`; any other `_meta`, or one that
    /// cannot be read, says nothing, and fails no reply.
    #[test]
    fn grok_is_known_by_its_initialize_meta() {
        let read = |meta: &str| -> bool {
            let reply: InitializeResult =
                serde_json::from_str(&format!(r#"{{"protocolVersion": 1{meta}}}"#)).unwrap();
            reply.grok
        };

        assert!(read(
            r#", "_meta": {"grokShell": true, "agentVersion": "1.0.116"}"#
        ));
        assert!(!read(""));
        assert!(!read(r#", "_meta": null"#));
        assert!(!read(r#", "_meta": {"grokShell": "yes"}"#));
        assert!(!read(r#", "_meta": [1, 2]"#));
        assert!(!read(r#", "_meta": {"n": 1e999}"#));
    }

    /// The mode each catalog agent's own mode select offers, as it reported it on 2026-12-20,
    /// is set to the one that asks, and nothing is set where it is on it already or offers
    /// none Postil knows.
    #[test]
    fn a_session_is_set_to_the_mode_that_asks_where_its_agent_offers_one() {
        let select = |id: &str, category: &str, current: &str, values: &[&str]| {
            serde_json::json!({
                "id": id,
                "name": "Mode",
                "category": category,
                "type": "select",
                "currentValue": current,
                "options": values.iter().map(|value| serde_json::json!({ "value": value, "name": value })).collect::<Vec<_>>(),
            })
        };

        let model = serde_json::json!({
            "id": "model", "category": "model", "type": "select", "currentValue": "m",
            "options": [{ "value": "default", "name": "Default" }],
        });
        let claude = [
            "default",
            "acceptEdits",
            "plan",
            "auto",
            "bypassPermissions",
        ];
        let agy = ["default", "accept-edits", "auto", "plan"];
        let codex = ["read-only", "auto", "full-access"];

        // The mode to set, as `(select id, value)`, where the session is on another.
        let asks = |options: &[Value], read_only| {
            asking_mode(options, None, read_only)
                .filter(AskingMode::drifted)
                .map(|asking| match asking.setter {
                    ModeSetter::Config(id) => (id, asking.wanted),
                    ModeSetter::SetMode => panic!("the select is there"),
                })
        };
        let mode = |value: &'static str| Some(("mode".to_owned(), value));

        for current in ["auto", "bypassPermissions", "acceptEdits", "plan"] {
            let options = [model.clone(), select("mode", "mode", current, &claude)];
            assert_eq!(asks(&options, false), mode("default"), "{current}");
            assert_eq!(asks(&options, true), mode("default"), "{current}");
        }

        assert_eq!(
            asks(&[select("mode", "mode", "default", &claude)], false),
            None
        );
        assert_eq!(
            asks(&[select("mode", "mode", "auto", &agy)], false),
            mode("default")
        );
        assert_eq!(
            asks(&[select("mode", "mode", "full-access", &codex)], false),
            mode("auto")
        );
        assert_eq!(asks(&[select("mode", "mode", "auto", &codex)], false), None);
        assert_eq!(
            asks(&[select("mode", "mode", "auto", &codex)], true),
            mode("read-only")
        );
        assert_eq!(
            asks(
                &[select("mode", "mode", "build", &["build", "plan"])],
                false
            ),
            None
        );

        // The model select's `default` is no mode; one found by its id alone is.
        assert_eq!(asks(std::slice::from_ref(&model), false), None);
        assert_eq!(
            asks(
                &[
                    select("perm", "other", "auto", &claude),
                    select("mode", "x", "auto", &claude)
                ],
                false
            ),
            Some(("mode".to_owned(), "default"))
        );
        assert_eq!(asks(&[], false), None);
    }

    /// An agent whose settings hold no mode select is set by its `modes`, as an adapter older
    /// than `configOptions` lists them, with the same choice of mode; a mode select, where
    /// there is one, wins, and so does its silence on a mode Postil does not know.
    #[test]
    fn an_older_adapter_s_modes_are_used_where_its_settings_hold_no_mode() {
        let modes = |current: &str, ids: &[&str]| {
            serde_json::json!({
                "currentModeId": current,
                "availableModes": ids.iter().map(|id| serde_json::json!({ "id": id, "name": id })).collect::<Vec<_>>(),
            })
        };
        let claude = modes(
            "bypassPermissions",
            &["default", "acceptEdits", "bypassPermissions"],
        );

        assert_eq!(
            asking_mode(&[], Some(&claude), false),
            Some(AskingMode {
                setter: ModeSetter::SetMode,
                wanted: "default",
                current: Some("bypassPermissions".to_owned()),
            })
        );

        let codex = modes("full-access", &["read-only", "auto", "full-access"]);
        let read_only = asking_mode(&[], Some(&codex), true).unwrap();
        assert_eq!(read_only.wanted, "read-only");
        assert!(read_only.drifted());

        let on_it = asking_mode(&[], Some(&modes("default", &["default"])), false).unwrap();
        assert!(!on_it.drifted());
        assert_eq!(
            asking_mode(&[], Some(&modes("build", &["build", "plan"])), false),
            None
        );
        assert_eq!(
            asking_mode(&[], Some(&serde_json::json!({"currentModeId": "x"})), false),
            None
        );
        assert_eq!(
            asking_mode(&[], Some(&serde_json::json!("auto")), false),
            None
        );

        let select = serde_json::json!({
            "id": "mode", "category": "mode", "type": "select", "currentValue": "build",
            "options": [{ "value": "build", "name": "Build" }, { "value": "plan", "name": "Plan" }],
        });
        assert_eq!(asking_mode(&[select], Some(&claude), false), None);
    }

    /// The mode an agent reports during a session is read from either update, of the session
    /// it names, and one that says nothing readable says no mode rather than failing.
    #[test]
    fn mode_updates_are_read_with_their_session() {
        let read = |text: &str| -> UpdateParams { serde_json::from_str(text).unwrap() };
        let mode = read(
            r#"{"sessionId": "S1", "update": {"sessionUpdate": "current_mode_update", "currentModeId": "auto"}}"#,
        );

        assert_eq!(mode.session_id.as_deref(), Some("S1"));
        assert_eq!(
            mode.update,
            SessionUpdate::CurrentModeUpdate {
                current_mode_id: Some("auto".to_owned())
            }
        );

        let odd =
            read(r#"{"update": {"sessionUpdate": "current_mode_update", "currentModeId": 3}}"#);
        assert_eq!(odd.session_id, None);
        assert_eq!(
            odd.update,
            SessionUpdate::CurrentModeUpdate {
                current_mode_id: None
            }
        );

        let options = read(
            r#"{"sessionId": "S1", "update": {"sessionUpdate": "config_option_update", "configOptions": [{"id": "mode", "type": "select", "currentValue": "auto", "options": []}]}}"#,
        );
        let SessionUpdate::ConfigOptionUpdate { config_options } = options.update else {
            panic!("{:?}", options.update);
        };
        assert_eq!(
            mode_config(&config_options).and_then(|(_, current, _)| current),
            Some("auto".to_owned())
        );
    }

    /// A capability counts only as the schema spells it; any other shape is "not supported",
    /// and none of them makes the reply unreadable.
    #[test]
    fn session_capabilities_are_read_as_the_schema_spells_them_and_never_fail_the_reply() {
        // From text, as a reply comes off the wire: the field is kept raw, which a `Value`
        // cannot give.
        let read_text = |capabilities: &str| -> SessionCapabilities {
            let reply: InitializeResult = serde_json::from_str(&format!(
                r#"{{"protocolVersion": 1, "agentCapabilities": {capabilities}}}"#
            ))
            .unwrap_or_else(|error| panic!("{capabilities} failed the reply: {error}"));
            reply.session_capabilities
        };
        let read = |capabilities: Value| read_text(&capabilities.to_string());
        let none = SessionCapabilities::default();
        let all = SessionCapabilities {
            load: true,
            resume: true,
            list: true,
            close: true,
            delete: false,
        };

        assert_eq!(
            read(serde_json::json!({"sessionCapabilities": {"delete": {}}})),
            SessionCapabilities {
                delete: true,
                ..none
            }
        );

        // As Grok 1.0.112 answered on 2026-12-18, with the fields the app does not read.
        assert_eq!(
            read(serde_json::json!({
                "loadSession": true,
                "promptCapabilities": {"image": true, "audio": false},
                "sessionCapabilities": {"list": {}, "resume": {}, "close": {}},
                "auth": {},
                "_meta": {"x.ai/fs_notify": true},
            })),
            all
        );

        // Each one stands alone.
        assert_eq!(
            read(serde_json::json!({"loadSession": true})),
            SessionCapabilities { load: true, ..none }
        );
        assert_eq!(
            read(serde_json::json!({"sessionCapabilities": {"resume": {"_meta": null}}})),
            SessionCapabilities {
                resume: true,
                ..none
            }
        );
        assert_eq!(
            read(serde_json::json!({"loadSession": false, "sessionCapabilities": {"close": {}}})),
            SessionCapabilities {
                close: true,
                ..none
            }
        );

        for odd in [
            serde_json::json!({}),
            Value::Null,
            serde_json::json!("all of them"),
            serde_json::json!([{"loadSession": true}]),
            serde_json::json!({"loadSession": "true", "sessionCapabilities": null}),
            serde_json::json!({"loadSession": 1, "sessionCapabilities": ["resume", "list"]}),
            serde_json::json!({
                "loadSession": null,
                "sessionCapabilities": {"resume": true, "list": null, "close": "yes"},
            }),
            // Antigravity 1.6.0 repeats its capabilities in snake case; only the schema's
            // spelling is read.
            serde_json::json!({"load_session": true, "session_capabilities": {"resume": {}}}),
        ] {
            assert_eq!(read(odd.clone()), none, "{odd}");
        }

        // Content a `Value` cannot hold: the field offers nothing, and the reply is still read.
        let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
        for unparsable in [
            r#"{"loadSession": true, "x": 1e999}"#.to_owned(),
            r#"{"loadSession": true, "x": "\ud800"}"#.to_owned(),
            format!(r#"{{"loadSession": true, "x": {deep}}}"#),
        ] {
            assert_eq!(read_text(&unparsable), none, "{unparsable}");
        }

        // No `agentCapabilities` at all.
        let reply: InitializeResult =
            serde_json::from_str(r#"{"protocolVersion": 1}"#).expect("read");
        assert_eq!(reply.session_capabilities, none);
    }

    /// The model select's value, else `models`, else `_meta`; a blank one is passed over.
    #[test]
    fn the_current_model_is_the_first_source_that_names_one() {
        let session = |config: &str, models: &str, meta: &str| -> NewSessionResult {
            serde_json::from_value(serde_json::json!({
                "sessionId": "S1",
                "configOptions": [{
                    "type": "select", "id": "model", "category": "model",
                    "currentValue": config, "options": []
                }],
                "models": { "currentModelId": models },
                "_meta": { "currentModelId": meta },
            }))
            .unwrap()
        };
        let current = |config, models, meta| session(config, models, meta).current_model();

        assert_eq!(current(" opus ", "sonnet", "x").as_deref(), Some("opus"));
        assert_eq!(current("", "sonnet", "x").as_deref(), Some("sonnet"));
        assert_eq!(current("  ", " ", "grok-5").as_deref(), Some("grok-5"));
        assert_eq!(current("", "", " "), None);
    }

    #[test]
    fn malformed_usage_reads_as_unknown_and_never_loses_the_turn_or_update() {
        let read = |usage: Value| -> PromptResult {
            serde_json::from_value(serde_json::json!({ "stopReason": "end_turn", "usage": usage }))
                .unwrap()
        };

        // A count as a string is read; a negative or fractional one is unknown.
        let usage = read(serde_json::json!({
            "inputTokens": "22137",
            "outputTokens": -3,
            "thoughtTokens": 1.5,
            "totalTokens": 40
        }))
        .token_usage();
        assert_eq!(
            usage,
            Some(PromptUsage {
                input_tokens: Some(22137),
                total_tokens: Some(40),
                ..PromptUsage::default()
            })
        );

        // Not an object at all: no usage, and the turn's stop reason still reads.
        let odd = read(serde_json::json!("lots"));
        assert_eq!(odd.stop_reason, StopReason::EndTurn);
        assert_eq!(odd.token_usage(), None);

        let update: SessionUpdate = serde_json::from_value(serde_json::json!({
            "sessionUpdate": "usage_update",
            "used": "1200",
            "size": null,
            "cost": { "amount": "free" }
        }))
        .unwrap();
        let SessionUpdate::UsageUpdate { used, size, cost } = update else {
            panic!("{update:?}");
        };
        assert_eq!((used, size, cost.is_none()), (Some(1200), None, true));
    }

    #[test]
    fn prompt_result_prefers_standard_usage_and_falls_back_to_grok_meta_usage() {
        let standard: PromptResult = serde_json::from_value(serde_json::json!({
            "stopReason": "end_turn",
            "usage": {
                "inputTokens": 100,
                "outputTokens": 20,
                "thoughtTokens": 5,
                "totalTokens": 120
            },
            "_meta": {
                "usage": { "inputTokens": 999, "costUsdTicks": 50_000_000 }
            }
        }))
        .unwrap();
        assert_eq!(
            standard.token_usage(),
            Some(PromptUsage {
                input_tokens: Some(100),
                output_tokens: Some(20),
                thought_tokens: Some(5),
                total_tokens: Some(120),
                ..PromptUsage::default()
            })
        );

        let cost = standard.turn_cost().unwrap();
        assert!((cost.amount - 0.005).abs() < 1e-9);
        assert_eq!(cost.currency, "USD");

        let grok: PromptResult = serde_json::from_value(serde_json::json!({
            "stopReason": "end_turn",
            "_meta": {
                "totalTokens": 22259,
                "usage": {
                    "inputTokens": 22137,
                    "outputTokens": 114,
                    "totalTokens": 22251,
                    "cachedReadTokens": 1664,
                    "cacheCreationTokens": 12,
                    "reasoningTokens": 113,
                    "costUsdTicks": 144_370_800
                }
            }
        }))
        .unwrap();
        assert_eq!(
            grok.token_usage(),
            Some(PromptUsage {
                input_tokens: Some(22137),
                output_tokens: Some(114),
                thought_tokens: Some(113),
                cached_read_tokens: Some(1664),
                cached_write_tokens: Some(12),
                total_tokens: Some(22251),
            })
        );

        let grok_cost = grok.turn_cost().unwrap();
        assert!((grok_cost.amount - 0.014_437_08).abs() < 1e-12);

        let empty: PromptResult = serde_json::from_value(serde_json::json!({
            "stopReason": "end_turn",
            "_meta": { "sessionId": "s1" }
        }))
        .unwrap();
        assert_eq!(empty.token_usage(), None);
        assert_eq!(empty.turn_cost(), None);

        // An empty top-level `usage: {}` does not shadow `_meta`, stringified proto3 `int64`
        // ticks parse, and `null` primary keys fall back to snake_case / outer `_meta`.
        let fallback: PromptResult = serde_json::from_value(serde_json::json!({
            "stopReason": "end_turn",
            "usage": {},
            "_meta": {
                "costUsdTicks": null,
                "cost_in_usd_ticks": " 250000000 ",
                "total_tokens": "15",
                "usage": {
                    "inputTokens": null,
                    "input_tokens": "10",
                    "output_tokens": 5,
                    "reasoning_tokens": 2,
                    "cache_read_input_tokens": 3,
                    "cache_creation_input_tokens": 1
                }
            }
        }))
        .unwrap();
        assert_eq!(
            fallback.token_usage(),
            Some(PromptUsage {
                input_tokens: Some(10),
                output_tokens: Some(5),
                thought_tokens: Some(2),
                cached_read_tokens: Some(3),
                cached_write_tokens: Some(1),
                total_tokens: Some(15),
            })
        );

        let fallback_cost = fallback.turn_cost().unwrap();
        assert!((fallback_cost.amount - 0.025).abs() < 1e-12);
    }

    #[test]
    fn available_commands_update_parses_names_and_ignores_extra_field_shapes() {
        let params: UpdateParams = serde_json::from_value(serde_json::json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "available_commands_update",
                "availableCommands": [
                    {
                        "name": "code-review",
                        "description": "Review code for bugs",
                        "input": { "hint": "[--fix] [<pr#>]" }
                    },
                    {
                        "name": "plan",
                        "description": null,
                        "input": ["unexpected", "array", "shape"]
                    }
                ]
            }
        }))
        .unwrap();
        assert_eq!(
            params.update,
            SessionUpdate::AvailableCommandsUpdate {
                available_commands: vec![
                    AvailableCommand {
                        name: "code-review".to_owned(),
                    },
                    AvailableCommand {
                        name: "plan".to_owned(),
                    },
                ],
            }
        );
    }

    /// Two turns' counts add up field by field; a count only one turn reports is kept as it is.
    #[test]
    fn the_counts_of_two_turns_add_up_field_by_field() {
        let first = PromptUsage {
            input_tokens: Some(10),
            output_tokens: Some(2),
            thought_tokens: None,
            cached_read_tokens: Some(5),
            cached_write_tokens: None,
            total_tokens: Some(u64::MAX),
        };
        let second = PromptUsage {
            input_tokens: Some(1),
            output_tokens: None,
            thought_tokens: Some(3),
            cached_read_tokens: Some(4),
            cached_write_tokens: None,
            total_tokens: Some(1),
        };
        assert_eq!(
            first.plus(second),
            PromptUsage {
                input_tokens: Some(11),
                output_tokens: Some(2),
                thought_tokens: Some(3),
                cached_read_tokens: Some(9),
                cached_write_tokens: None,
                total_tokens: Some(u64::MAX),
            }
        );
    }
}
