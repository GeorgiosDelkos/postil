//! Per-CLI session transcript parsers for Claude, Codex, Grok, and Antigravity.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{
    ClaudeSession, FileStamp, Resume, USD_TICKS_PER_DOLLAR, add_prompt_usage, bytes_contain,
    cached_claude, cached_or_parse, cached_resumable, file_stem_id, normalize_cwd,
    percent_decode_path, read_on, read_small_json, should_skip_cwd, u64_of, usd,
};
use crate::acp::PromptUsage;
use crate::usage::ledger::{LedgerRecord, RECORD_VERSION, RunOrigin, RunOutcome};
use crate::usage::parse_rfc3339_secs;

// ---- Claude (`~/.claude/projects/<dir>/*.jsonl`) --------------------------------------------

pub(super) fn scan_claude_projects(
    projects_dir: &Path,
    postil_dir: &Path,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    out: &mut Vec<LedgerRecord>,
) {
    let Ok(projects) = fs::read_dir(projects_dir) else {
        return;
    };
    for project in projects.flatten() {
        let Ok(kind) = project.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(project.path()) else {
            continue;
        };
        let first = out.len();
        let mut sessions_with_subagents = Vec::new();
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                sessions_with_subagents.push(path);
                continue;
            }
            if !kind.is_file() || path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let id = file_stem_id(&path, "claude");
            let session = ClaudeSession {
                id: &id,
                postil_dir,
            };
            let records = cached_claude(&path, &session, false, prev, next);
            out.extend_from_slice(&records);
        }
        // A session read from its `cost-state` already counts every request of its process,
        // its subagents' too: theirs would count twice. (Not every such record has a cost.)
        let priced: HashSet<String> = out[first..]
            .iter()
            .filter(|record| record.whole_process)
            .map(|record| record.run_id.clone())
            .collect();
        for session_dir in sessions_with_subagents {
            let run_id = format!("cli:{}", file_stem_id(&session_dir, "claude"));
            if !priced.contains(&run_id) {
                scan_claude_subagents(&session_dir, postil_dir, prev, next, out);
            }
        }
    }
}

/// The transcripts of a session's subagents, `<project>/<session>/subagents/*.jsonl`: their
/// requests are in no line of the session's own file. Each is cached on its own file, and its
/// records carry the session's id and count as more model rows of that session, not as
/// sessions of their own.
fn scan_claude_subagents(
    session_dir: &Path,
    postil_dir: &Path,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    out: &mut Vec<LedgerRecord>,
) {
    let Ok(entries) = fs::read_dir(session_dir.join("subagents")) else {
        return;
    };
    let session_id = file_stem_id(session_dir, "claude");
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|k| k.is_file())
            || path.extension().and_then(|e| e.to_str()) != Some("jsonl")
        {
            continue;
        }
        let session = ClaudeSession {
            id: &session_id,
            postil_dir,
        };
        let records = cached_claude(&path, &session, true, prev, next);
        out.extend_from_slice(&records);
    }
}

#[derive(Clone, Default)]
pub(super) struct ClaudeAccum {
    cwd: String,
    first_ts: Option<u64>,
    last_ts: Option<u64>,
    pub(super) tool_calls: u64,
    tool_calls_by_model: BTreeMap<String, u64>,
    cost_state: Option<Value>,
    pub(super) requests: BTreeMap<String, (String, PromptUsage)>,
    anon_seq: u64,
}

/// A typed Claude transcript line parsed in one pass without building a full `Value` tree.
/// `message` is borrowed as a raw JSON slice so non-assistant lines (prompts, tool results)
/// never allocate or buffer `message`; only `"assistant"` lines parse [`ClaudeMessage`].
#[derive(serde::Deserialize)]
struct ClaudeLine<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "str_or_none")]
    kind: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    timestamp: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    cwd: Option<std::borrow::Cow<'a, str>>,
    #[serde(
        rename = "requestId",
        default,
        borrow,
        deserialize_with = "str_or_none"
    )]
    request_id: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow)]
    message: Option<&'a serde_json::value::RawValue>,
}

#[derive(serde::Deserialize)]
struct ClaudeMessage<'a> {
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    id: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    model: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, deserialize_with = "value_or_none")]
    usage: Option<ClaudeUsage>,
    #[serde(default, deserialize_with = "tool_uses")]
    content: u64,
}

#[derive(serde::Deserialize)]
struct ClaudeUsage {
    #[serde(default, deserialize_with = "u64_or_none")]
    input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "u64_or_none")]
    cache_read_input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "u64_or_none")]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "u64_or_none")]
    output_tokens: Option<u64>,
    #[serde(default, deserialize_with = "value_or_none")]
    output_tokens_details: Option<ClaudeOutputDetails>,
}

#[derive(serde::Deserialize)]
struct ClaudeOutputDetails {
    #[serde(default, deserialize_with = "u64_or_none")]
    thinking_tokens: Option<u64>,
}

/// A string field, or `None` for any other value, which is skipped without being kept.
fn str_or_none<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<std::borrow::Cow<'de, str>>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum StrOrOther<'a> {
        Str(#[serde(borrow)] std::borrow::Cow<'a, str>),
        Other(serde::de::IgnoredAny),
    }
    Ok(
        match <StrOrOther<'_> as serde::Deserialize>::deserialize(deserializer)? {
            StrOrOther::Str(text) => Some(text),
            StrOrOther::Other(_) => None,
        },
    )
}

/// A `u64` field, or `None` for any other value, skipped without failing the line.
fn u64_or_none<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum IntOrOther {
        Int(u64),
        Other(serde::de::IgnoredAny),
    }
    Ok(
        match <IntOrOther as serde::Deserialize>::deserialize(deserializer)? {
            IntOrOther::Int(n) => Some(n),
            IntOrOther::Other(_) => None,
        },
    )
}

/// A typed value `T`, or `None` for any other JSON shape, skipped without failing the line.
fn value_or_none<'de, T: serde::Deserialize<'de>, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum TypedOrOther<T> {
        Typed(T),
        Other(serde::de::IgnoredAny),
    }
    Ok(
        match <TypedOrOther<T> as serde::Deserialize>::deserialize(deserializer)? {
            TypedOrOther::Typed(value) => Some(value),
            TypedOrOther::Other(_) => None,
        },
    )
}

/// Counts array elements while skipping every item's body without allocating it.
fn seq_len_or_zero<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    struct Count;
    impl<'de> serde::de::Visitor<'de> for Count {
        type Value = u64;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a JSON array or other value")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<u64, A::Error> {
            let mut count = 0u64;
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {
                count += 1;
            }
            Ok(count)
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<u64, A::Error> {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(0)
        }
    }
    deserializer.deserialize_any(Count)
}

/// The records of one Claude transcript at `path`, of `session`, read from
/// where `from` stopped (whole when `None`). With `keep`, also the state to go on from next
/// time: as of the end of its last whole line, so a line still being written is read again.
pub(super) fn parse_claude_from(
    path: &Path,
    session: &ClaudeSession<'_>,
    fallback_ts: u64,
    from: Option<Resume<ClaudeAccum>>,
    keep: bool,
) -> (Vec<LedgerRecord>, Option<Resume<ClaudeAccum>>) {
    let (acc, skipped, resume) = read_on(
        path,
        from,
        keep,
        |line, acc, skipped| read_claude_line(line, acc, skipped, session.postil_dir),
        claude_long_line,
    );
    if skipped {
        return (Vec::new(), resume);
    }
    if let Some(cost_state) = &acc.cost_state
        && let Some(records) = claude_from_cost_state(cost_state, &acc, session.id, fallback_ts)
    {
        return (records, resume);
    }

    (claude_from_requests(acc, session.id, fallback_ts), resume)
}

/// Reads one line of a Claude transcript into `acc`. Returns false to read no more: the
/// session ran inside `~/.postil`, which `skipped` then says.
pub(super) fn read_claude_line(
    line: &[u8],
    acc: &mut ClaudeAccum,
    skipped: &mut bool,
    postil_dir: &Path,
) -> bool {
    // Most of a transcript's bytes are prompts, thinking text, and tool outputs. Parse every
    // line once into a typed `ClaudeLine` so assistant lines never build a full `Value` tree;
    // only the rare `cost-state` summary line parses as `Value`.
    let Ok(parsed) = serde_json::from_slice::<ClaudeLine<'_>>(line) else {
        return true;
    };
    if acc.cwd.is_empty()
        && let Some(cwd) = parsed.cwd.as_deref().filter(|s| !s.is_empty())
    {
        acc.cwd = normalize_cwd(cwd);
        if should_skip_cwd(&acc.cwd, postil_dir) {
            *skipped = true;

            return false;
        }
    }
    if let Some(ts) = parsed.timestamp.as_deref().and_then(parse_rfc3339_secs) {
        acc.first_ts = Some(acc.first_ts.map_or(ts, |prev| prev.min(ts)));
        acc.last_ts = Some(acc.last_ts.map_or(ts, |prev| prev.max(ts)));
    }
    match parsed.kind.as_deref() {
        Some("cost-state") => {
            if let Ok(entry) = serde_json::from_slice::<Value>(line) {
                acc.cost_state = Some(entry);
            }
        }
        Some("assistant") => {
            if let Some(raw) = parsed.message
                && let Ok(msg) = serde_json::from_str::<ClaudeMessage<'_>>(raw.get())
            {
                record_claude_assistant(parsed.request_id.as_deref(), &msg, acc);
            }
        }
        _ => {}
    }

    true
}

#[derive(serde::Deserialize)]
struct OptString(#[serde(deserialize_with = "string_or_none")] Option<String>);

#[derive(serde::Deserialize)]
struct LongClaudeMessage {
    #[serde(default, deserialize_with = "string_or_none")]
    id: Option<String>,
    #[serde(default, deserialize_with = "string_or_none")]
    model: Option<String>,
    #[serde(default)]
    usage: Option<Value>,
    #[serde(default, deserialize_with = "tool_uses")]
    content: u64,
}

struct OptLongClaudeMessage(Option<LongClaudeMessage>);
impl<'de> serde::Deserialize<'de> for OptLongClaudeMessage {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::{IgnoredAny, MapAccess, Visitor};
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Option<LongClaudeMessage>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional message object")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                <LongClaudeMessage as serde::Deserialize>::deserialize(
                    serde::de::value::MapAccessDeserializer::new(map),
                )
                .map(Some)
            }
            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(None)
            }
            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(None)
            }
            fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
                Ok(None)
            }
            fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
                Ok(None)
            }
            fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
                Ok(None)
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(None)
            }
            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(None)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(None)
            }
        }

        deserializer.deserialize_any(V).map(Self)
    }
}

/// A Claude transcript line too long to hold (a tool call writing a large file, say): what
/// [`read_claude_line`] reads of it, as a short line, its content's blocks read for their
/// kind only and the rest passed over as it streams. `None` when it is not such an object.
fn claude_long_line(line: &mut dyn Read) -> Option<Vec<u8>> {
    use serde::de::{IgnoredAny, MapAccess, Visitor};

    #[derive(Default)]
    struct Line {
        kind: Option<String>,
        timestamp: Option<String>,
        cwd: Option<String>,
        request_id: Option<String>,
        message: Option<LongClaudeMessage>,
    }
    impl<'de> serde::Deserialize<'de> for Line {
        fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct LineVisitor;
            impl<'de> Visitor<'de> for LineVisitor {
                type Value = Line;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a Claude transcript line object")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Line, A::Error> {
                    let mut out = Line::default();
                    while let Some(key) = map.next_key::<String>()? {
                        match key.as_str() {
                            "type" => out.kind = map.next_value::<OptString>()?.0,
                            "timestamp" => out.timestamp = map.next_value::<OptString>()?.0,
                            "cwd" => out.cwd = map.next_value::<OptString>()?.0,
                            "requestId" => out.request_id = map.next_value::<OptString>()?.0,
                            "message" => {
                                // Non-assistant lines (user prompts, tool results) carry no
                                // usage and can hold multi-MB string payloads; skip via
                                // `IgnoredAny` in O(1) memory.
                                if out.kind.as_deref().is_some_and(|k| k != "assistant") {
                                    let _ = map.next_value::<IgnoredAny>()?;
                                } else {
                                    out.message = map.next_value::<OptLongClaudeMessage>()?.0;
                                }
                            }
                            _ => {
                                let _ = map.next_value::<IgnoredAny>()?;
                            }
                        }
                    }
                    Ok(out)
                }
            }
            deserializer.deserialize_map(LineVisitor)
        }
    }

    let mut stream = serde_json::Deserializer::from_reader(line);
    let read = <Line as serde::Deserialize>::deserialize(&mut stream).ok()?;
    let message = read.message.map(|message| {
        let blocks = usize::try_from(message.content.min(4_096)).unwrap_or(4_096);
        serde_json::json!({
            "id": message.id,
            "model": message.model,
            "usage": message.usage,
            "content": vec![serde_json::json!({ "type": "tool_use" }); blocks],
        })
    });

    serde_json::to_vec(&serde_json::json!({
        "type": read.kind,
        "timestamp": read.timestamp,
        "cwd": read.cwd,
        "requestId": read.request_id,
        "message": message,
    }))
    .ok()
}

/// As [`str_or_none`], owned: for a line read from a stream.
fn string_or_none<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(str_or_none(deserializer)?.map(std::borrow::Cow::into_owned))
}

struct IsTypeKey(bool);
impl<'de> serde::Deserialize<'de> for IsTypeKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl serde::de::Visitor<'_> for KeyVisitor {
            type Value = bool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a content block field name")
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<bool, E> {
                Ok(value == "type")
            }
        }
        deserializer.deserialize_identifier(KeyVisitor).map(Self)
    }
}

struct IsToolUse(bool);
impl<'de> serde::Deserialize<'de> for IsToolUse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KindVisitor;
        impl<'de> serde::de::Visitor<'de> for KindVisitor {
            type Value = bool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a content block type")
            }
            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<bool, E> {
                Ok(value == "tool_use")
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(false)
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(false)
            }
        }
        deserializer.deserialize_any(KindVisitor).map(Self)
    }
}

struct BlockToolUse(bool);
impl<'de> serde::Deserialize<'de> for BlockToolUse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BlockVisitor;
        impl<'de> serde::de::Visitor<'de> for BlockVisitor {
            type Value = bool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a content block")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
                let mut is_tool_use = false;
                while let Some(IsTypeKey(is_type)) = map.next_key::<IsTypeKey>()? {
                    if is_type {
                        is_tool_use = map.next_value::<IsToolUse>()?.0;
                    } else {
                        let _ = map.next_value::<serde::de::IgnoredAny>()?;
                    }
                }
                Ok(is_tool_use)
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<bool, E> {
                Ok(false)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<bool, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(false)
            }
        }
        deserializer.deserialize_any(BlockVisitor).map(Self)
    }
}

/// How many of a message's content blocks are tool calls, each block read for its `type`
/// alone and the rest of it (a whole file's text) passed over as it streams without buffering.
/// Non-array content or non-object elements count as zero without failing the message.
fn tool_uses<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    struct Count;
    impl<'de> serde::de::Visitor<'de> for Count {
        type Value = u64;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a message's content")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<u64, A::Error> {
            let mut calls = 0u64;
            while let Some(BlockToolUse(is_tool_use)) = seq.next_element::<BlockToolUse>()? {
                if is_tool_use {
                    calls += 1;
                }
            }
            Ok(calls)
        }
        fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_unit<E: serde::de::Error>(self) -> Result<u64, E> {
            Ok(0)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<u64, A::Error> {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(0)
        }
    }
    deserializer.deserialize_any(Count)
}

fn record_claude_assistant(
    request_id: Option<&str>,
    msg: &ClaudeMessage<'_>,
    acc: &mut ClaudeAccum,
) {
    let model = msg
        .model
        .as_deref()
        .filter(|m| !m.is_empty() && !m.starts_with('<'))
        .unwrap_or("Default");

    if msg.content > 0 {
        acc.tool_calls = acc.tool_calls.saturating_add(msg.content);
        let entry = acc.tool_calls_by_model.entry(model.to_owned()).or_insert(0);
        *entry = entry.saturating_add(msg.content);
    }

    let Some(usage) = msg.usage.as_ref() else {
        return;
    };

    let raw_in = usage.input_tokens.unwrap_or(0);
    let cache_r = usage.cache_read_input_tokens.unwrap_or(0);
    let cache_w = usage.cache_creation_input_tokens.unwrap_or(0);
    let out_tok = usage.output_tokens.unwrap_or(0);
    let thought = usage
        .output_tokens_details
        .as_ref()
        .and_then(|d| d.thinking_tokens);
    let in_tok = raw_in.saturating_add(cache_r).saturating_add(cache_w);
    let total = in_tok.saturating_add(out_tok);
    if total == 0 {
        return;
    }

    let req_key = request_id
        .or(msg.id.as_deref())
        .filter(|s| !s.is_empty())
        .map_or_else(
            || {
                acc.anon_seq += 1;
                format!("anon-{}", acc.anon_seq)
            },
            str::to_owned,
        );
    acc.requests.insert(
        req_key,
        (
            model.to_owned(),
            PromptUsage {
                input_tokens: Some(in_tok),
                output_tokens: Some(out_tok),
                cached_read_tokens: (cache_r > 0).then_some(cache_r),
                cached_write_tokens: (cache_w > 0).then_some(cache_w),
                thought_tokens: thought.filter(|&n| n > 0),
                total_tokens: Some(total),
            },
        ),
    );
}

fn claude_from_cost_state(
    state: &Value,
    acc: &ClaudeAccum,
    session_id: &str,
    fallback_ts: u64,
) -> Option<Vec<LedgerRecord>> {
    let models = state.get("modelUsage")?.as_object()?;
    let started_at = u64_of(state, "startTime")
        .map(|ms| ms / 1000)
        .or(acc.first_ts)
        .unwrap_or(fallback_ts);
    let duration = u64_of(state, "totalDuration").map_or_else(
        || acc.last_ts.unwrap_or(started_at).saturating_sub(started_at),
        |ms| ms / 1000,
    );

    let mut entries = Vec::new();
    for (model_name, bucket) in models {
        let raw_in = u64_of(bucket, "inputTokens").unwrap_or(0);
        let cache_r = u64_of(bucket, "cacheReadInputTokens").unwrap_or(0);
        let cache_w = u64_of(bucket, "cacheCreationInputTokens").unwrap_or(0);
        let out_tok = u64_of(bucket, "outputTokens").unwrap_or(0);
        let thought = u64_of(bucket, "thinkingTokens").unwrap_or(0);
        let in_tok = raw_in.saturating_add(cache_r).saturating_add(cache_w);
        let total = in_tok.saturating_add(out_tok);
        let cost_usd = bucket
            .get("costUSD")
            .and_then(Value::as_f64)
            .filter(|&c| c.is_finite() && c > 0.0);
        if total == 0 && cost_usd.is_none() {
            continue;
        }

        entries.push((
            model_name.clone(),
            PromptUsage {
                input_tokens: Some(in_tok),
                output_tokens: Some(out_tok),
                cached_read_tokens: (cache_r > 0).then_some(cache_r),
                cached_write_tokens: (cache_w > 0).then_some(cache_w),
                thought_tokens: (thought > 0).then_some(thought),
                total_tokens: Some(total),
            },
            cost_usd,
        ));
    }

    if entries.is_empty() {
        return None;
    }

    let session = ModelSession {
        agent: "Claude",
        session_id,
        cwd: &acc.cwd,
        started_at,
        ended_at: started_at.saturating_add(duration),
        tool_calls: acc.tool_calls,
        tool_calls_by_model: &acc.tool_calls_by_model,
        whole_process: true,
    };

    Some(session.records(entries))
}

fn claude_from_requests(acc: ClaudeAccum, session_id: &str, fallback_ts: u64) -> Vec<LedgerRecord> {
    let mut by_model: BTreeMap<String, PromptUsage> = BTreeMap::new();
    for (model, usage) in acc.requests.into_values() {
        add_prompt_usage(by_model.entry(model).or_default(), &usage);
    }

    if by_model.is_empty() {
        return Vec::new();
    }

    let started_at = acc.first_ts.unwrap_or(fallback_ts);
    let ended_at = acc.last_ts.unwrap_or(started_at).max(started_at);
    let session = ModelSession {
        agent: "Claude",
        session_id,
        cwd: &acc.cwd,
        started_at,
        ended_at,
        tool_calls: acc.tool_calls,
        tool_calls_by_model: &acc.tool_calls_by_model,
        whole_process: false,
    };

    session.records(
        by_model
            .into_iter()
            .map(|(model, tokens)| (model, tokens, None))
            .collect(),
    )
}

/// A session that ran on one or more models, to be told as one record per model.
struct ModelSession<'a> {
    agent: &'static str,
    session_id: &'a str,
    cwd: &'a str,
    started_at: u64,
    ended_at: u64,
    /// Every tool call of the session, and those known to be a model's.
    tool_calls: u64,
    tool_calls_by_model: &'a BTreeMap<String, u64>,
    whole_process: bool,
}

impl ModelSession<'_> {
    /// One record per model of `entries`: its name, its tokens, and its cost in US dollars when
    /// known. The model with the most tokens (the first by name among equals, rather than
    /// whichever sorts first) is the session's own record, with its time and the tool calls no
    /// model of `entries` made; the others are more model rows of the same session.
    fn records(&self, entries: Vec<(String, PromptUsage, Option<f64>)>) -> Vec<LedgerRecord> {
        let primary_idx = entries
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                a.1.total_tokens
                    .unwrap_or(0)
                    .cmp(&b.1.total_tokens.unwrap_or(0))
                    .then_with(|| b.0.cmp(&a.0))
            })
            .map_or(0, |(idx, _)| idx);
        let tools_of = |model: &str| self.tool_calls_by_model.get(model).copied().unwrap_or(0);
        let assigned_tools: u64 = entries.iter().map(|(name, _, _)| tools_of(name)).sum();
        let leftover_tools = self.tool_calls.saturating_sub(assigned_tools);

        entries
            .into_iter()
            .enumerate()
            .map(|(idx, (model, tokens, cost_usd))| {
                let secondary = idx != primary_idx;
                let model_tools = tools_of(&model);
                LedgerRecord {
                    version: RECORD_VERSION,
                    run_id: format!("cli:{}", self.session_id),
                    repo: self.cwd.to_owned(),
                    agent: self.agent.to_owned(),
                    model: Some(model),
                    origin: RunOrigin::Notes,
                    outcome: RunOutcome::Ended,
                    started_at: self.started_at,
                    ended_at: if secondary {
                        self.started_at
                    } else {
                        self.ended_at
                    },
                    tokens,
                    context_used: None,
                    context_size: None,
                    cost: cost_usd.map(usd),
                    tool_calls: if secondary {
                        model_tools
                    } else {
                        model_tools.saturating_add(leftover_tools)
                    },
                    secondary_model: secondary,
                    whole_process: self.whole_process,
                }
            })
            .collect()
    }
}

// ---- Codex (`~/.codex/sessions/**/*.jsonl`) -------------------------------------------------

struct CodexWalk<'a> {
    postil_dir: &'a Path,
    prev: &'a HashMap<PathBuf, FileStamp>,
    next: &'a mut HashMap<PathBuf, FileStamp>,
    out: &'a mut Vec<LedgerRecord>,
}

pub(super) fn scan_codex_dir(
    dir: &Path,
    postil_dir: &Path,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    out: &mut Vec<LedgerRecord>,
) {
    let mut walk = CodexWalk {
        postil_dir,
        prev,
        next,
        out,
    };
    walk_codex(dir, 0, &mut walk);
}

fn walk_codex(dir: &Path, depth: u8, walk: &mut CodexWalk<'_>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if kind.is_dir() {
            walk_codex(&path, depth + 1, walk);
        } else if kind.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            let postil_dir = walk.postil_dir;
            let records =
                cached_resumable(&path, walk.prev, walk.next, |fallback_ts, from, keep| {
                    parse_codex_from(&path, postil_dir, fallback_ts, from, keep)
                });
            walk.out.extend_from_slice(&records);
        }
    }
}

/// What every line of a Codex transcript is read for: its kind, its time, and its payload,
/// left unparsed until its kind asks for it. A field of another type than a string reads as
/// absent, as `Value::as_str` would have it.
#[derive(serde::Deserialize)]
struct CodexLine<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "str_or_none")]
    kind: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    timestamp: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow)]
    payload: Option<&'a serde_json::value::RawValue>,
}

/// A Codex payload read for its `type` alone: the rest (a tool's whole output, say) is passed
/// over without being copied into a `Value`.
#[derive(serde::Deserialize)]
struct CodexPayloadKind<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "str_or_none")]
    kind: Option<std::borrow::Cow<'a, str>>,
}

/// The `type` of a Codex payload, `None` when it has none or is not an object.
fn codex_payload_kind(payload: &serde_json::value::RawValue) -> Option<std::borrow::Cow<'_, str>> {
    serde_json::from_str::<CodexPayloadKind<'_>>(payload.get())
        .ok()
        .and_then(|head| head.kind)
}

/// What a Codex transcript's lines are read into. Its `token_count` events are running
/// totals, so the last one read is the session's.
#[derive(Clone, Default)]
pub(super) struct CodexAccum {
    cwd: String,
    model: Option<String>,
    first_ts: Option<u64>,
    last_ts: Option<u64>,
    tool_calls: u64,
    last_usage: Option<PromptUsage>,
}

/// The record of one Codex transcript at `path`, read from where `from` stopped (whole when
/// `None`), and with `keep` the state to go on from next time, as [`read_on`] gives it.
pub(super) fn parse_codex_from(
    path: &Path,
    postil_dir: &Path,
    fallback_ts: u64,
    from: Option<Resume<CodexAccum>>,
    keep: bool,
) -> (Vec<LedgerRecord>, Option<Resume<CodexAccum>>) {
    let (acc, skipped, resume) = read_on(
        path,
        from,
        keep,
        |line, acc, skipped| read_codex_line(line, acc, skipped, postil_dir),
        |_| None,
    );
    if skipped {
        return (Vec::new(), resume);
    }
    let Some(tokens) = acc.last_usage else {
        return (Vec::new(), resume);
    };

    let started_at = acc.first_ts.unwrap_or(fallback_ts);
    let ended_at = acc.last_ts.unwrap_or(started_at).max(started_at);
    let record = LedgerRecord {
        version: RECORD_VERSION,
        run_id: format!("cli:{}", file_stem_id(path, "codex")),
        repo: acc.cwd,
        agent: "Codex".to_owned(),
        model: acc.model,
        origin: RunOrigin::Notes,
        outcome: RunOutcome::Ended,
        started_at,
        ended_at,
        tokens,
        context_used: None,
        context_size: None,
        cost: None,
        tool_calls: acc.tool_calls,
        secondary_model: false,
        whole_process: false,
    };

    (vec![record], resume)
}

/// Reads one line of a Codex transcript into `acc`. Returns false to read no more: the session
/// ran inside `~/.postil`, which `skipped` then says.
fn read_codex_line(
    line: &[u8],
    acc: &mut CodexAccum,
    skipped: &mut bool,
    postil_dir: &Path,
) -> bool {
    // Most of a transcript's bytes are tool calls' outputs, read only for their kind: each line
    // is read for its head, and its payload parsed only as far as its kind needs.
    let Ok(entry) = serde_json::from_slice::<CodexLine<'_>>(line) else {
        return true;
    };
    if let Some(ts) = entry.timestamp.as_deref().and_then(parse_rfc3339_secs) {
        acc.first_ts = Some(acc.first_ts.map_or(ts, |prev| prev.min(ts)));
        acc.last_ts = Some(acc.last_ts.map_or(ts, |prev| prev.max(ts)));
    }
    let Some(payload) = entry.payload.filter(|raw| raw.get().starts_with('{')) else {
        return true;
    };
    match entry.kind.as_deref() {
        Some("session_meta" | "turn_context") => {
            let Ok(payload) = serde_json::from_str::<Value>(payload.get()) else {
                return true;
            };
            if acc.cwd.is_empty()
                && let Some(dir) = payload.get("cwd").and_then(Value::as_str)
            {
                acc.cwd = normalize_cwd(dir);
                if should_skip_cwd(&acc.cwd, postil_dir) {
                    *skipped = true;

                    return false;
                }
            }
            if let Some(m) = payload
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                acc.model = Some(m.to_owned());
            }
        }
        Some("response_item") => {
            if matches!(
                codex_payload_kind(payload).as_deref(),
                Some("function_call" | "custom_tool_call")
            ) {
                acc.tool_calls += 1;
            }
        }
        Some("event_msg") if codex_payload_kind(payload).as_deref() == Some("token_count") => {
            if let Ok(payload) = serde_json::from_str::<Value>(payload.get())
                && let Some(total_obj) = payload
                    .get("info")
                    .and_then(|info| info.get("total_token_usage"))
                    .filter(|v| v.is_object())
                && let Some(parsed) = parse_codex_token_usage(total_obj)
            {
                acc.last_usage = Some(parsed);
            }
        }
        _ => {}
    }

    true
}

fn parse_codex_token_usage(obj: &Value) -> Option<PromptUsage> {
    let in_tok = u64_of(obj, "input_tokens").unwrap_or(0);
    let cache_r = u64_of(obj, "cached_input_tokens").unwrap_or(0);
    let out_tok = u64_of(obj, "output_tokens").unwrap_or(0);
    let thought = u64_of(obj, "reasoning_output_tokens").unwrap_or(0);
    let total = u64_of(obj, "total_tokens").unwrap_or_else(|| in_tok.saturating_add(out_tok));

    (total > 0).then_some(PromptUsage {
        input_tokens: Some(in_tok),
        output_tokens: Some(out_tok),
        cached_read_tokens: (cache_r > 0).then_some(cache_r),
        cached_write_tokens: None,
        thought_tokens: (thought > 0).then_some(thought),
        total_tokens: Some(total),
    })
}

// ---- Grok (`~/.grok/sessions/<encoded-cwd>/<session-id>/`) ----------------------------------

pub(super) fn scan_grok_projects(
    sessions_dir: &Path,
    postil_dir: &Path,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    out: &mut Vec<LedgerRecord>,
) {
    let Ok(projects) = fs::read_dir(sessions_dir) else {
        return;
    };
    for project in projects.flatten() {
        let Ok(kind) = project.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let encoded_name = project.file_name().to_string_lossy().into_owned();
        let decoded_dir = normalize_cwd(&percent_decode_path(&encoded_name));
        if should_skip_cwd(&decoded_dir, postil_dir) {
            continue;
        }
        let Ok(sessions) = fs::read_dir(project.path()) else {
            continue;
        };
        for session in sessions.flatten() {
            if !session.file_type().is_ok_and(|k| k.is_dir()) {
                continue;
            }
            let session_dir = session.path();
            let usage_file = session_dir.join("usage.json");
            // The summary (the session's folder) and the signals (written as it ends) come and
            // change apart from the usage.
            let companions = [
                session_dir.join("summary.json"),
                session_dir.join("signals.json"),
            ];
            let records = cached_or_parse(&usage_file, &companions, prev, next, |fallback_ts| {
                parse_grok_session(&session_dir, &decoded_dir, postil_dir, fallback_ts)
            });
            out.extend_from_slice(&records);
        }
    }
}

fn parse_grok_session(
    session_dir: &Path,
    decoded_dir: &str,
    postil_dir: &Path,
    fallback_ts: u64,
) -> Vec<LedgerRecord> {
    let Some(usage_json) = read_small_json(&session_dir.join("usage.json")) else {
        return Vec::new();
    };
    let summary_json = read_small_json(&session_dir.join("summary.json"));
    let signals_json = read_small_json(&session_dir.join("signals.json"));

    let info_cwd = summary_json
        .as_ref()
        .and_then(|s| {
            s.get("info")
                .and_then(|i| i.get("cwd"))
                .and_then(Value::as_str)
        })
        .filter(|s| !s.is_empty());
    let cwd = if let Some(dir) = info_cwd {
        normalize_cwd(dir)
    } else {
        let git_root = summary_json
            .as_ref()
            .and_then(|s| s.get("git_root_dir").and_then(Value::as_str))
            .filter(|s| !s.is_empty());
        git_root.map_or_else(|| decoded_dir.to_owned(), normalize_cwd)
    };
    if should_skip_cwd(&cwd, postil_dir) {
        return Vec::new();
    }

    let started_at = summary_json
        .as_ref()
        .and_then(|s| s.get("created_at").and_then(Value::as_str))
        .or_else(|| usage_json.get("updatedAt").and_then(Value::as_str))
        .and_then(parse_rfc3339_secs)
        .unwrap_or(fallback_ts);
    let duration = signals_json
        .as_ref()
        .and_then(|s| u64_of(s, "sessionDurationSeconds"))
        .unwrap_or(0);
    let tool_calls = signals_json
        .as_ref()
        .and_then(|s| u64_of(s, "toolCallCount"))
        .unwrap_or(0);

    let session_id = file_stem_id(session_dir, "grok");
    let Some(session_obj) = usage_json.get("session").filter(|v| v.is_object()) else {
        return Vec::new();
    };

    let primary_model = session_obj
        .get("primaryModelId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());

    // The session's own record, with its time and its tool calls, which no model is told for.
    let own = |record: &mut LedgerRecord| {
        record.secondary_model = false;
        record.ended_at = started_at.saturating_add(duration);
        record.tool_calls = tool_calls;
    };
    let mut out = Vec::new();
    if let Some(by_model) = session_obj.get("modelUsage").and_then(Value::as_object) {
        out.extend(by_model.iter().filter_map(|(model_name, bucket)| {
            grok_model_slice(
                &session_id,
                &cwd,
                Some(model_name.as_str()),
                bucket,
                started_at,
            )
        }));
        if !out.is_empty() {
            let primary_idx = primary_model
                .and_then(|name| out.iter().position(|r| r.model.as_deref() == Some(name)))
                .unwrap_or_else(|| {
                    out.iter()
                        .enumerate()
                        .max_by(|(_, a), (_, b)| {
                            a.tokens
                                .total_tokens
                                .unwrap_or(0)
                                .cmp(&b.tokens.total_tokens.unwrap_or(0))
                                .then_with(|| b.model.cmp(&a.model))
                        })
                        .map_or(0, |(idx, _)| idx)
                });
            own(&mut out[primary_idx]);
        }
    }

    if out.is_empty()
        && let Some(mut rec) =
            grok_model_slice(&session_id, &cwd, primary_model, session_obj, started_at)
    {
        own(&mut rec);
        out.push(rec);
    }

    out
}

/// What `bucket` (one model's usage, or the whole session's) counts, as one more model row of
/// its session; the caller makes one the session's own record. `None` when it holds neither
/// tokens nor a cost.
fn grok_model_slice(
    session_id: &str,
    cwd: &str,
    model: Option<&str>,
    bucket: &Value,
    started_at: u64,
) -> Option<LedgerRecord> {
    let in_tok = u64_of(bucket, "inputTokens").unwrap_or(0);
    let out_tok = u64_of(bucket, "outputTokens").unwrap_or(0);
    let cache_r = u64_of(bucket, "cachedReadTokens").unwrap_or(0);
    let cache_w = u64_of(bucket, "cacheCreationTokens").unwrap_or(0);
    let thought = u64_of(bucket, "reasoningTokens").unwrap_or(0);
    let total = u64_of(bucket, "totalTokens").unwrap_or_else(|| in_tok.saturating_add(out_tok));

    let cost = bucket
        .get("costUsdTicks")
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()))
        })
        .filter(|&ticks| ticks.is_finite() && ticks > 0.0)
        .map(|ticks| usd(ticks / USD_TICKS_PER_DOLLAR));
    if total == 0 && cost.is_none() {
        return None;
    }

    Some(LedgerRecord {
        version: RECORD_VERSION,
        run_id: format!("cli:{session_id}"),
        repo: cwd.to_owned(),
        agent: "Grok".to_owned(),
        model: model.filter(|s| !s.is_empty()).map(str::to_owned),
        origin: RunOrigin::Notes,
        outcome: RunOutcome::Ended,
        started_at,
        ended_at: started_at,
        tokens: PromptUsage {
            input_tokens: Some(in_tok),
            output_tokens: Some(out_tok),
            cached_read_tokens: (cache_r > 0).then_some(cache_r),
            cached_write_tokens: (cache_w > 0).then_some(cache_w),
            thought_tokens: (thought > 0).then_some(thought),
            total_tokens: Some(total),
        },
        context_used: None,
        context_size: None,
        cost,
        tool_calls: 0,
        secondary_model: true,
        whole_process: false,
    })
}

// ---- Antigravity (`~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript.jsonl`)

#[derive(Clone, Default)]
struct AntigravityAccum {
    cwd: String,
    first_ts: Option<u64>,
    last_ts: Option<u64>,
    tool_calls: u64,
    tool_calls_by_model: BTreeMap<String, u64>,
    by_model: BTreeMap<String, PromptUsage>,
}

/// Lightweight typed projection of an Antigravity transcript line: skips large text,
/// thinking blocks, and tool-call arguments without building a `serde_json::Value` tree.
#[derive(serde::Deserialize)]
struct AntigravityLine<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "str_or_none")]
    entry_type: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    content: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    created_at: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    model: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, deserialize_with = "u64_or_none")]
    input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "u64_or_none")]
    cache_read_tokens: Option<u64>,
    #[serde(default, deserialize_with = "u64_or_none")]
    output_tokens: Option<u64>,
    #[serde(default, deserialize_with = "seq_len_or_zero")]
    tool_calls: u64,
}

pub(super) fn scan_antigravity_brain(
    brain_dir: &Path,
    postil_dir: &Path,
    prev: &HashMap<PathBuf, FileStamp>,
    next: &mut HashMap<PathBuf, FileStamp>,
    out: &mut Vec<LedgerRecord>,
) {
    let Ok(conversations) = fs::read_dir(brain_dir) else {
        return;
    };
    for conv in conversations.flatten() {
        if !conv.file_type().is_ok_and(|k| k.is_dir()) {
            continue;
        }
        let conv_dir = conv.path();
        let transcript = conv_dir.join(".system_generated/logs/transcript.jsonl");
        let conv_id = conv.file_name().to_string_lossy().into_owned();
        let session = AntigravitySession {
            id: &conv_id,
            postil_dir,
        };
        let records = cached_resumable(&transcript, prev, next, |fallback_ts, from, keep| {
            parse_antigravity_from(&transcript, &session, fallback_ts, from, keep)
        });
        out.extend_from_slice(&records);
    }
}

struct AntigravitySession<'a> {
    id: &'a str,
    postil_dir: &'a Path,
}

fn parse_antigravity_from(
    path: &Path,
    session: &AntigravitySession<'_>,
    fallback_ts: u64,
    from: Option<Resume<AntigravityAccum>>,
    keep: bool,
) -> (Vec<LedgerRecord>, Option<Resume<AntigravityAccum>>) {
    let (acc, skipped, resume) = read_on(
        path,
        from,
        keep,
        |line, acc, skipped| read_antigravity_line(line, acc, skipped, session.postil_dir),
        antigravity_long_line,
    );
    if skipped || acc.by_model.is_empty() {
        return (Vec::new(), resume);
    }

    let started_at = acc.first_ts.unwrap_or(fallback_ts);
    let ended_at = acc.last_ts.unwrap_or(started_at).max(started_at);
    let model_session = ModelSession {
        agent: "Antigravity",
        session_id: session.id,
        cwd: &acc.cwd,
        started_at,
        ended_at,
        tool_calls: acc.tool_calls,
        tool_calls_by_model: &acc.tool_calls_by_model,
        whole_process: false,
    };
    let out = model_session.records(
        acc.by_model
            .into_iter()
            .map(|(model, tokens)| (model, tokens, None))
            .collect(),
    );

    (out, resume)
}

fn read_antigravity_line(
    line: &[u8],
    acc: &mut AntigravityAccum,
    skipped: &mut bool,
    postil_dir: &Path,
) -> bool {
    let want_cwd = acc.cwd.is_empty();
    let maybe_planner = bytes_contain(line, b"\"PLANNER_RESPONSE\"");
    let maybe_context =
        want_cwd && (bytes_contain(line, b"\"USER_INPUT\"") || bytes_contain(line, b"\"SYSTEM\""));
    if !maybe_planner && !maybe_context {
        return true;
    }

    let Ok(entry) = serde_json::from_slice::<AntigravityLine<'_>>(line) else {
        return true;
    };
    let entry_type = entry.entry_type.as_deref();
    if want_cwd
        && matches!(entry_type, Some("USER_INPUT" | "SYSTEM"))
        && let Some(content) = entry.content.as_deref()
        && let Some(found) = extract_antigravity_workspace(content)
    {
        acc.cwd = normalize_cwd(&found);
        if should_skip_cwd(&acc.cwd, postil_dir) {
            *skipped = true;

            return false;
        }
    }

    if entry_type != Some("PLANNER_RESPONSE") {
        return true;
    }

    if let Some(ts) = entry.created_at.as_deref().and_then(parse_rfc3339_secs) {
        acc.first_ts = Some(acc.first_ts.map_or(ts, |prev| prev.min(ts)));
        acc.last_ts = Some(acc.last_ts.map_or(ts, |prev| prev.max(ts)));
    }

    let model = entry
        .model
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("Default");
    if entry.tool_calls > 0 {
        acc.tool_calls = acc.tool_calls.saturating_add(entry.tool_calls);
        let count = acc.tool_calls_by_model.entry(model.to_owned()).or_insert(0);
        *count = count.saturating_add(entry.tool_calls);
    }

    let in_tok = entry.input_tokens.unwrap_or(0);
    let cache_r = entry.cache_read_tokens.unwrap_or(0);
    let out_tok = entry.output_tokens.unwrap_or(0);
    let total = in_tok.saturating_add(out_tok);
    if total == 0 {
        return true;
    }

    let step_usage = PromptUsage {
        input_tokens: Some(in_tok),
        output_tokens: Some(out_tok),
        cached_read_tokens: (cache_r > 0).then_some(cache_r),
        cached_write_tokens: None,
        thought_tokens: None,
        total_tokens: Some(total),
    };
    add_prompt_usage(
        acc.by_model.entry(model.to_owned()).or_default(),
        &step_usage,
    );

    true
}

/// Streams an oversize Antigravity line (> 2 MiB) so giant `PLANNER_RESPONSE` entries still
/// contribute their tokens and tool-call counts without buffering unbounded `"content"` strings.
fn antigravity_long_line(line: &mut dyn Read) -> Option<Vec<u8>> {
    const WORKSPACE_PREFIX_LIMIT: usize = 256 * 1024;
    struct PrefixCapture<'a> {
        inner: &'a mut dyn Read,
        prefix: Vec<u8>,
    }
    impl Read for PrefixCapture<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            if self.prefix.len() < WORKSPACE_PREFIX_LIMIT {
                let take = (WORKSPACE_PREFIX_LIMIT - self.prefix.len()).min(n);
                self.prefix.extend_from_slice(&buf[..take]);
            }
            Ok(n)
        }
    }

    // Omit `content` so serde skips arbitrary multi-MB string payloads in O(1) memory via
    // `IgnoredAny`; workspace markers for `USER_INPUT`/`SYSTEM` are extracted from the bounded
    // prefix captured above.
    #[derive(serde::Deserialize)]
    struct Line {
        #[serde(rename = "type", default, deserialize_with = "string_or_none")]
        entry_type: Option<String>,
        #[serde(default, deserialize_with = "string_or_none")]
        created_at: Option<String>,
        #[serde(default, deserialize_with = "string_or_none")]
        model: Option<String>,
        #[serde(default, deserialize_with = "u64_or_none")]
        input_tokens: Option<u64>,
        #[serde(default, deserialize_with = "u64_or_none")]
        cache_read_tokens: Option<u64>,
        #[serde(default, deserialize_with = "u64_or_none")]
        output_tokens: Option<u64>,
        #[serde(default, deserialize_with = "seq_len_or_zero")]
        tool_calls: u64,
    }

    let mut capture = PrefixCapture {
        inner: line,
        prefix: Vec::new(),
    };
    let mut stream = serde_json::Deserializer::from_reader(&mut capture);
    let read = <Line as serde::Deserialize>::deserialize(&mut stream).ok()?;
    if matches!(read.entry_type.as_deref(), Some("USER_INPUT" | "SYSTEM")) {
        let workspace = extract_antigravity_workspace_from_json_prefix(&capture.prefix)?;

        return serde_json::to_vec(&serde_json::json!({
            "type": read.entry_type,
            "created_at": read.created_at,
            "content": format!("Command Working Directory: {workspace}\n"),
        }))
        .ok();
    }

    if read.entry_type.as_deref() != Some("PLANNER_RESPONSE") {
        return None;
    }
    let calls = usize::try_from(read.tool_calls.min(4_096)).unwrap_or(4_096);

    serde_json::to_vec(&serde_json::json!({
        "type": read.entry_type,
        "created_at": read.created_at,
        "model": read.model,
        "input_tokens": read.input_tokens,
        "cache_read_tokens": read.cache_read_tokens,
        "output_tokens": read.output_tokens,
        "tool_calls": vec![serde_json::json!(null); calls],
    }))
    .ok()
}

fn extract_antigravity_workspace_from_json_prefix(raw: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let normalized = text.replace("\\n", "\n").replace("\\/", "/");
    let workspace = extract_antigravity_workspace(&normalized)?;
    let cleaned = workspace.split('"').next().unwrap_or(&workspace).trim();

    cleaned.starts_with('/').then(|| cleaned.to_owned())
}

fn extract_antigravity_workspace(content: &str) -> Option<String> {
    if let Some((_, rest)) = content.split_once("Command Working Directory:") {
        let line = rest.lines().next()?.trim();
        if line.starts_with('/') {
            return Some(line.to_owned());
        }
    }
    if let Some((_, rest)) = content.split_once("Active Workspaces:") {
        for line in rest.lines().take(4) {
            if let Some(path) = line.trim().strip_prefix("- ")
                && path.trim().starts_with('/')
            {
                return Some(path.trim().to_owned());
            }
        }
    }
    None
}
