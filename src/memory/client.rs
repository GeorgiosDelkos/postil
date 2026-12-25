//! The MCP client of hippius-mem's stdio server: one [`Server`] process, newline-delimited
//! JSON-RPC 2.0 over its pipes (MCP 2025-06-18, as hippius-mem 0.7.1 speaks it, spike S3), and
//! the hand-written types of the tools Postil calls.
//!
//! One request is in flight at a time: [`Server::call_tool`] writes a request and reads until
//! the reply with its id, skipping any other. The server had read every earlier request before
//! it answered it, so it is reading its input when a request is written. A recall is small (its
//! text is cut at [`super::RECALL_TEXT_LIMIT`], under the pipe's buffer however it is escaped)
//! and never fills the pipe. A remember carries a body of up to [`super::BODY_WRITE_LIMIT`],
//! 16 KiB, more once escaped as JSON, which can be over a pipe's 16 KiB buffer: its write waits
//! while the server reads it, and that wait is not bounded by the call's deadline. A server that
//! stopped reading would hold the memory thread until it exits, or is killed with its group when
//! the project changes or the window closes.

use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::de::{DeserializeOwned, IgnoredAny};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::child;
use crate::sync::lock;

/// The tools Postil calls. A server whose `tools/list` lacks one does not match this Postil.
pub(super) const REQUIRED_TOOLS: [&str; 5] = ["get", "history", "recall", "refresh", "remember"];

/// The MCP version Postil speaks: hippius-mem 0.7.1's (spike S3, 2026-11-26).
const PROTOCOL_VERSION: &str = "2025-06-18";

/// The longest line read from the server, in bytes; a longer one is skipped, and fails the
/// request waiting. Arbitrary: far above a recall's pointers or a 64 KiB note with its history.
const LINE_LIMIT: u64 = 16 << 20;

/// How much of the server's standard error is kept, in bytes: the end, which says why it
/// exited. Arbitrary: a few of its log lines.
const STDERR_TAIL: usize = 4096;

/// How long a server whose output ended may take to close its standard error, so its last
/// words come with the error. Arbitrary: a process that exits closes both at once.
const STDERR_GRACE: Duration = Duration::from_millis(500);

/// How often [`Server::call_tool_unless`] asks whether its reply is still wanted. Arbitrary: too
/// short to notice in what waits behind the call.
const UNWANTED_POLL: Duration = Duration::from_millis(50);

/// A running hippius-mem server, in its own process group. Dropping it kills the group and
/// reaps the process.
pub(super) struct Server {
    child: Child,
    stdin: ChildStdin,
    /// The replies the reader thread read, in order; closed once the server's output ended.
    replies: Receiver<Reply>,
    stderr: Arc<Mutex<Vec<u8>>>,
    next_id: u64,
}

/// Why a server's handshake did not succeed.
#[derive(Debug)]
pub(super) enum StartError {
    /// It did not finish the handshake.
    Failed(CallError),
    /// Its `tools/list` lacks `missing`; `server` is the name and version its `initialize`
    /// gave.
    Incompatible {
        missing: Vec<&'static str>,
        server: String,
    },
}

/// Why a call failed.
#[derive(Debug)]
pub(super) enum CallError {
    /// The server's output ended: it exited, or closed it. `stderr` is the end of what it
    /// printed there.
    Exited { stderr: String },
    /// The server had exited before the request was written: the write failed, and its output
    /// then ended. Nothing reached it, so the request may be sent again to a new one.
    NotSent { stderr: String },
    /// No reply came by the deadline. The server may still answer: it must be stopped.
    TimedOut,
    /// The caller of [`Server::call_tool_unless`] stopped waiting. The server is left to finish,
    /// and its late reply is skipped by its id.
    GaveWay,
    /// The deadline of a [`Server::call_tool_unless`] came. The server is left to finish too.
    Late,
    /// The server answered with an error: its message, as it wrote it.
    Refused(String),
    /// The server answered with something else than the tool's result.
    Unreadable(String),
}

impl Server {
    /// Starts `command`, with threads reading its output. Waits for nothing: the handshake is
    /// [`Server::handshake`], so the caller can make the process stoppable first.
    pub(super) fn spawn(mut command: Command) -> io::Result<Self> {
        let mut child = command
            // Its own group, so stopping it ends what it started too.
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let stdin = child.stdin.take().expect("stdin was piped");
        let stdout = child.stdout.take().expect("stdout was piped");
        let stderr_pipe = child.stderr.take().expect("stderr was piped");

        let stderr = Arc::new(Mutex::new(Vec::new()));
        // One reply is in flight at a time; a few more are stale ones, which a call skips.
        let (sender, replies) = mpsc::sync_channel(4);
        let (stderr_done, stderr_closed) = mpsc::sync_channel(1);
        let tail = Arc::clone(&stderr);
        let started = spawn_thread("memory-stderr", move || {
            keep_tail(stderr_pipe, &tail);
            // The reader may have stopped waiting; nobody listens then.
            stderr_done.send(()).ok();
        })
        .and_then(|()| {
            spawn_thread("memory-stdout", move || {
                read_replies(stdout, &sender);
                // The output ended: wait for the last words before the receiver sees the end.
                stderr_closed.recv_timeout(STDERR_GRACE).ok();
            })
        });

        let server = Self {
            child,
            stdin,
            replies,
            stderr,
            next_id: 1,
        };

        // On failure `server` is dropped here, which stops the process.
        started.map(|()| server)
    }

    /// The process id, which is also its group's id while it runs.
    pub(super) fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Runs the MCP handshake (`initialize`, `notifications/initialized`, `tools/list`) by
    /// `deadline`, and checks that the server offers every tool in [`REQUIRED_TOOLS`]. Does not
    /// wait past the deadline.
    pub(super) fn handshake(&mut self, deadline: Instant) -> Result<(), StartError> {
        let params = serde_json::json!({
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": "postil", "version": env!("CARGO_PKG_VERSION") },
        });

        let initialized: Initialized = self
            .request("initialize", &params, deadline)
            .and_then(read)
            .map_err(StartError::Failed)?;

        self.notify("notifications/initialized");
        let tools: ToolList = self
            .request("tools/list", &serde_json::json!({}), deadline)
            .and_then(read)
            .map_err(StartError::Failed)?;
        let missing: Vec<&'static str> = REQUIRED_TOOLS
            .into_iter()
            .filter(|name| !tools.tools.iter().any(|tool| tool.name == *name))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }

        let info = initialized.server_info;

        Err(StartError::Incompatible {
            missing,
            server: format!("{} {}", info.name, info.version),
        })
    }

    /// Calls the tool `name` with `arguments` and reads its result, the JSON in its one text
    /// content, as a `T`. Waits for the reply until `deadline`, no longer.
    pub(super) fn call_tool<T: DeserializeOwned>(
        &mut self,
        name: &str,
        arguments: &impl Serialize,
        deadline: Instant,
    ) -> Result<T, CallError> {
        let params = serde_json::json!({ "name": name, "arguments": arguments });
        let result = self.request("tools/call", &params, deadline)?;

        tool_result(name, result)
    }

    /// As [`Server::call_tool`], but gives up as soon as `is_unwanted` says so, asked every
    /// [`UNWANTED_POLL`]: for a call nothing should wait behind.
    pub(super) fn call_tool_unless<T: DeserializeOwned>(
        &mut self,
        name: &str,
        arguments: &impl Serialize,
        deadline: Instant,
        is_unwanted: impl Fn() -> bool,
    ) -> Result<T, CallError> {
        let params = serde_json::json!({ "name": name, "arguments": arguments });
        let (id, sent) = self.write_request("tools/call", &params);
        let result = loop {
            let until = deadline.min(Instant::now() + UNWANTED_POLL);
            match self.reply_to(id, sent, until) {
                Err(CallError::TimedOut) if is_unwanted() => return Err(CallError::GaveWay),
                Err(CallError::TimedOut) if Instant::now() < deadline => {}
                Err(CallError::TimedOut) => return Err(CallError::Late),
                other => break other?,
            }
        };

        tool_result(name, result)
    }

    /// Sends request `method` and waits for its reply until `deadline`.
    fn request(
        &mut self,
        method: &str,
        params: &impl Serialize,
        deadline: Instant,
    ) -> Result<Value, CallError> {
        let (id, sent) = self.write_request(method, params);

        self.reply_to(id, sent, deadline)
    }

    /// Writes request `method`, and returns its id and whether it was written.
    fn write_request(&mut self, method: &str, params: &impl Serialize) -> (u64, bool) {
        let id = self.next_id;
        self.next_id += 1;
        let line =
            serde_json::json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });

        // Anything still queued answers a request given up on: the next reply is this one's.
        while self.replies.try_recv().is_ok() {}
        let sent = self.send(&line);

        (id, sent)
    }

    /// Waits until `deadline` for the reply to the request `id`, which `sent` says was written.
    fn reply_to(&self, id: u64, sent: bool, deadline: Instant) -> Result<Value, CallError> {
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.replies.recv_timeout(left) {
                // One request at a time: a reply no id names is this one's.
                Ok(reply) if reply.id.is_none_or(|of| of == id) => return reply.result,
                // A reply to an earlier request, which ran out of time, or a second reply.
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) => return Err(CallError::TimedOut),
                Err(RecvTimeoutError::Disconnected) => {
                    let stderr = self.last_words();

                    return Err(if sent {
                        CallError::Exited { stderr }
                    } else {
                        CallError::NotSent { stderr }
                    });
                }
            }
        }
    }

    fn notify(&mut self, method: &str) {
        self.send(&serde_json::json!({ "jsonrpc": "2.0", "method": method }));
    }

    /// Writes `message`, and returns whether it was written.
    fn send(&mut self, message: &Value) -> bool {
        let mut line = message.to_string();
        line.push('\n');
        // A server that exited closed its input, and the write fails (Rust ignores SIGPIPE).
        // The caller still waits for the reply: it then sees the output end, after the reader
        // waited for the last words on standard error, which say why it exited (no
        // configuration, say). Failing here would report it without them.
        self.stdin
            .write_all(line.as_bytes())
            .and_then(|()| self.stdin.flush())
            .is_ok()
    }

    /// The end of what the server printed on standard error, which says why it exited.
    fn last_words(&self) -> String {
        String::from_utf8_lossy(&lock(&self.stderr))
            .trim()
            .to_owned()
    }
}

impl std::fmt::Debug for Server {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Server")
            .field("pid", &self.child.id())
            .field("next_id", &self.next_id)
            .finish_non_exhaustive()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        // The group first, and the process reaped after it, so its pid, the group's id,
        // cannot have been reused (child::kill_group).
        child::kill_group(self.child.id());
        // Fails when the group's kill already took it, or it had exited: both fine.
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

/// One JSON-RPC reply, as the reader thread hands it over. `id` is `None` for one that names
/// no request: an error with a null id (the server could not read a request), or a line too
/// long to read.
#[derive(Debug)]
struct Reply {
    id: Option<u64>,
    result: Result<Value, CallError>,
}

/// Any message the server sends. Only replies (no method) are read; its notifications (log lines)
/// and requests are dropped, as Postil declares no capability a server request could need.
#[derive(Debug, Deserialize)]
struct Incoming {
    id: Option<Value>,
    method: Option<String>,
    result: Option<Value>,
    error: Option<RpcError>,
}

#[derive(Debug, Deserialize)]
struct RpcError {
    #[serde(default)]
    message: String,
}

/// Reads the server's output line by line, handing each reply to `replies`, until it ends or
/// the receiver is gone.
fn read_replies(stdout: impl Read, replies: &SyncSender<Reply>) {
    let mut stdout = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        line.clear();
        // `read_until` and `skip_until` retry an interrupted read: an error is a real one.
        match (&mut stdout).take(LINE_LIMIT).read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let reply = if line.last() != Some(&b'\n') && line.len() as u64 == LINE_LIMIT {
            if stdout.skip_until(b'\n').is_err() {
                return;
            }
            // Its id is somewhere in it: the request waiting gets this, not a timeout.
            Reply {
                id: None,
                result: Err(CallError::Unreadable(format!(
                    "hippius-mem answered with a line over {} MiB",
                    LINE_LIMIT >> 20
                ))),
            }
        } else {
            let Ok(message) = serde_json::from_slice::<Incoming>(&line) else {
                continue;
            };
            if message.method.is_some() {
                continue;
            }
            let result = match message.error {
                Some(error) => Err(CallError::Refused(error.message)),
                None => Ok(message.result.unwrap_or(Value::Null)),
            };
            match message.id {
                Some(Value::Number(id)) if id.as_u64().is_some() => Reply {
                    id: id.as_u64(),
                    result,
                },
                // An error for a request the server could not read names none.
                // (serde reads a null id as `None`.)
                None if result.is_err() => Reply { id: None, result },
                _ => continue,
            }
        };
        release_if_large(&mut line);
        if replies.send(reply).is_err() {
            return;
        }
    }
}

/// The most a line buffer keeps between replies, in bytes. Arbitrary: far above a recall's.
const KEPT_BUFFER: usize = 1 << 20;

/// Frees `line`'s buffer when a long reply grew it past [`KEPT_BUFFER`]: one long reply does
/// not keep it for the server's life.
fn release_if_large(line: &mut Vec<u8>) {
    if line.capacity() > KEPT_BUFFER {
        *line = Vec::new();
    }
}

/// Keeps the last [`STDERR_TAIL`] bytes of `stderr` in `tail`. Reading also keeps the server
/// from blocking on a full pipe.
fn keep_tail(mut stderr: impl Read, tail: &Mutex<Vec<u8>>) {
    let mut buffer = [0; 4096];
    loop {
        let read = match stderr.read(&mut buffer) {
            Ok(0) => return,
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        let mut tail = lock(tail);
        tail.extend_from_slice(&buffer[..read]);
        let excess = tail.len().saturating_sub(STDERR_TAIL);
        tail.drain(..excess);
    }
}

fn spawn_thread(name: &str, run: impl FnOnce() + Send + 'static) -> io::Result<()> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(run)
        .map(drop)
}

/// The JSON in the one text content of the tool `name`'s `result`, as a `T`.
fn tool_result<T: DeserializeOwned>(name: &str, result: Value) -> Result<T, CallError> {
    let result: ToolResult = read(result)?;
    let text = result
        .content
        .into_iter()
        .find_map(|content| (content.kind == "text").then_some(content.text))
        .unwrap_or_default();
    if result.is_error {
        return Err(CallError::Refused(text));
    }

    serde_json::from_str(&text)
        .map_err(|error| CallError::Unreadable(format!("hippius-mem's {name}: {error}")))
}

fn read<T: DeserializeOwned>(value: Value) -> Result<T, CallError> {
    serde_json::from_value(value).map_err(|error| CallError::Unreadable(error.to_string()))
}

// ---- The messages ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Initialized {
    server_info: ServerInfo,
}

#[derive(Debug, Deserialize)]
struct ServerInfo {
    name: String,
    #[serde(default)]
    version: String,
}

#[derive(Debug, Deserialize)]
struct ToolList {
    tools: Vec<Tool>,
}

#[derive(Debug, Deserialize)]
struct Tool {
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolResult {
    #[serde(default)]
    content: Vec<Content>,
    #[serde(default)]
    is_error: bool,
}

#[derive(Debug, Deserialize)]
struct Content {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    text: String,
}

// ---- The tools' results, as the page gets them --------------------------------------------

/// What `recall` found: hippius-mem's pointers, best first.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub(crate) struct Recall {
    pub(super) pointers: Vec<Pointer>,
}

/// One memory `recall` found. `updated` is in milliseconds since the Unix epoch.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct Pointer {
    /// Unchecked: [`MemoryId::parse`](crate::memory::MemoryId::parse) checks it before a call
    /// uses it.
    pub(super) id: String,
    pub(super) summary: String,
    /// What kind of fact it is (`gotcha`, `decision`, ...).
    #[serde(
        default,
        rename(serialize = "noteType", deserialize = "note_type"),
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) kind: Option<String>,
    /// The repository it was written for, or `global`.
    #[serde(default, skip_serializing)]
    pub(super) repo: Option<String>,
    /// A low-confidence guess (hippius-mem 0.7.1 leaves the field out otherwise).
    #[serde(default)]
    pub(super) weak: bool,
    author: String,
    updated: u64,
}

/// One memory whole, as `get` gives it. Times are in milliseconds since the Unix epoch.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Detail {
    id: String,
    note_type: String,
    author: String,
    created: u64,
    updated: u64,
    tags: Vec<String>,
    summary: String,
    body: String,
}

impl From<Note> for Detail {
    fn from(note: Note) -> Self {
        Self {
            id: note.id,
            note_type: note.kind,
            author: note.author,
            created: note.created,
            updated: note.updated,
            tags: note.tags,
            summary: note.summary,
            body: note.body,
        }
    }
}

/// The changes to a memory, oldest first, as the page gets them.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Changes {
    history: Vec<Op>,
}

impl From<History> for Changes {
    fn from(history: History) -> Self {
        Self {
            history: history.entries.into_iter().map(Op::from).collect(),
        }
    }
}

/// One change to a memory, from its history.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Op {
    /// `Remember`, `Edit`, `Forget`, `Link`, ..., as hippius-mem names it.
    kind: String,
    author: String,
    anchor: Anchor,
}

impl From<HistoryEntry> for Op {
    fn from(entry: HistoryEntry) -> Self {
        let anchor = match entry.anchor {
            None => Anchor::None,
            Some(AnchorProof {
                reference: AnchorRef::Local(_),
            }) => Anchor::Local,
            Some(AnchorProof {
                reference: AnchorRef::OnChain(_),
            }) => Anchor::Chain,
        };
        Self {
            kind: entry.kind,
            author: entry.author,
            anchor,
        }
    }
}

/// Where an op's Merkle root was anchored, as `history` says. Postil does not check the
/// proof itself: it shows where the anchor is, and a local one's proof comes from the same
/// vault as the op.
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Anchor {
    /// Not anchored yet.
    None,
    /// Anchored in the vault.
    Local,
    /// Committed on chain.
    Chain,
}

/// `remember`'s result: the new memory's id, unchecked, and the scope it was written to.
#[derive(Debug, Deserialize)]
pub(super) struct RawRemembered {
    pub(super) id: String,
    pub(super) repo: String,
}

/// What `refresh` did: how many notes it indexed.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub(crate) struct Refreshed {
    indexed: u64,
}

/// `get`'s result.
#[derive(Debug, Deserialize)]
pub(super) struct Note {
    pub(super) id: String,
    #[serde(rename = "note_type")]
    pub(super) kind: String,
    pub(super) author: String,
    created: u64,
    updated: u64,
    #[serde(default)]
    tags: Vec<String>,
    pub(super) summary: String,
    pub(super) body: String,
}

/// `get`'s result for several ids: the notes it could read.
#[derive(Debug, Deserialize)]
pub(super) struct Notes {
    pub(super) notes: Vec<Note>,
}

/// `history`'s result.
#[derive(Debug, Deserialize)]
pub(super) struct History {
    entries: Vec<HistoryEntry>,
}

#[derive(Debug, Deserialize)]
struct HistoryEntry {
    kind: String,
    author: String,
    anchor: Option<AnchorProof>,
}

#[derive(Debug, Deserialize)]
struct AnchorProof {
    reference: AnchorRef,
}

/// Where a root was anchored: hippius-mem's `AnchorRef`, an externally tagged enum whose
/// fields Postil does not read.
#[derive(Debug, Deserialize)]
enum AnchorRef {
    Local(IgnoredAny),
    OnChain(IgnoredAny),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replies_to(output: &[u8]) -> Vec<Reply> {
        let (sender, receiver) = mpsc::sync_channel(16);
        read_replies(output, &sender);
        drop(sender);

        receiver.into_iter().collect()
    }

    #[test]
    fn an_error_naming_no_request_and_an_over_long_line_reach_the_request_waiting() {
        let mut output = Vec::new();
        output.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}\n");
        output.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"ping\"}\n");
        output.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":\"x\",\"result\":{}}\n");

        // A number that is no request's id names none, and is no answer to the one waiting.
        output.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":-1,\"result\":{}}\n");
        output.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":1.5,\"result\":{}}\n");
        output.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":null,\"result\":{}}\n");
        output.extend_from_slice(
            b"{\"jsonrpc\":\"2.0\",\"id\":null,\"error\":{\"code\":-32700,\"message\":\"parse error\"}}\n",
        );

        output.resize(
            output.len() + usize::try_from(LINE_LIMIT).unwrap() + 5,
            b' ',
        );
        output.extend_from_slice(b"\n{\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"a\":1}}\n");

        // The last line, which the output's end ends instead of a line break, is still read.
        output.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":8,\"result\":2}");

        let replies = replies_to(&output);
        assert_eq!(replies.len(), 4, "{replies:?}");

        assert!(
            matches!(&replies[0], Reply { id: None, result: Err(CallError::Refused(m)) } if m == "parse error"),
            "{replies:?}"
        );
        assert!(
            matches!(&replies[1], Reply { id: None, result: Err(CallError::Unreadable(m)) } if m.contains("over 16 MiB")),
            "{replies:?}"
        );
        assert!(
            matches!(&replies[2], Reply { id: Some(7), result: Ok(v) } if v["a"] == 1),
            "{replies:?}"
        );
        assert!(
            matches!(&replies[3], Reply { id: Some(8), result: Ok(v) } if *v == 2),
            "{replies:?}"
        );
    }

    #[test]
    fn a_long_reply_s_buffer_is_freed_and_an_ordinary_one_kept() {
        for (capacity, kept) in [(KEPT_BUFFER + 1, false), (KEPT_BUFFER, true), (64, true)] {
            let mut line = Vec::with_capacity(capacity);
            let had = line.capacity();
            release_if_large(&mut line);
            assert_eq!(line.capacity() == had, kept, "{capacity}");
        }
    }

    /// A server that answers each request first with a reply to another id, then its own.
    #[test]
    fn a_reply_to_another_request_is_not_taken_for_this_one_s() {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            r#"while read -r line; do
                 id=$(printf '%s' "$line" | sed 's/.*"id":\([0-9]*\).*/\1/')
                 printf '{"jsonrpc":"2.0","id":%s,"result":"stale"}\n' "$((id + 100))"
                 printf '{"jsonrpc":"2.0","id":%s,"result":"mine"}\n' "$id"
               done"#,
        ]);
        let mut server = Server::spawn(command).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        for _ in 0..2 {
            let answer = server
                .request("ping", &serde_json::json!({}), deadline)
                .unwrap();
            assert_eq!(answer, "mine");
        }
    }
}
