//! Per-CLI session transcript parsers for Claude, Codex, Grok, and Antigravity.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs;
use std::io::Read;
use std::path::Path;

use serde::de::{Deserialize, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use super::{
    Resume, Scan, Session, USD_TICKS_PER_DOLLAR, add_prompt_usage, bytes_contain, cached_claude,
    cached_or_parse, cached_resumable, file_stem_id, normalize_cwd, percent_decode_path, read_on,
    read_small_json, should_skip_cwd, u64_of, usd,
};
use crate::acp::PromptUsage;
use crate::usage::ledger::{LedgerRecord, RECORD_VERSION, RunOrigin, RunOutcome};
use crate::usage::parse_rfc3339_secs;

/// Whether `path` is named as a transcript, `*.jsonl`.
fn is_jsonl(path: &Path) -> bool {
    path.extension().is_some_and(|kind| kind == "jsonl")
}

/// The first and the last time a transcript's lines name.
#[derive(Clone, Copy, Default)]
struct Times {
    first: Option<u64>,
    last: Option<u64>,
}

impl Times {
    /// Takes in the time of one more line, when it has one that reads.
    fn add(&mut self, timestamp: Option<&str>) {
        if let Some(ts) = timestamp.and_then(parse_rfc3339_secs) {
            self.first = Some(self.first.map_or(ts, |prev| prev.min(ts)));
            self.last = Some(self.last.map_or(ts, |prev| prev.max(ts)));
        }
    }

    /// When the session started and ended; `fallback_ts` when no line says.
    fn span(self, fallback_ts: u64) -> (u64, u64) {
        let started_at = self.first.unwrap_or(fallback_ts);
        (started_at, self.last.unwrap_or(started_at).max(started_at))
    }
}

/// The record of a session of `agent` that ran in `cwd` and spent `tokens`, with nothing more
/// known of it: no model, no time after its start, no cost and no tool call.
fn session_record(
    agent: &str,
    session_id: &str,
    cwd: &str,
    started_at: u64,
    tokens: PromptUsage,
) -> LedgerRecord {
    LedgerRecord {
        version: RECORD_VERSION,
        run_id: format!("cli:{session_id}"),
        repo: cwd.to_owned(),
        agent: agent.to_owned(),
        model: None,
        origin: RunOrigin::Notes,
        outcome: RunOutcome::Ended,
        started_at,
        ended_at: started_at,
        tokens,
        context_used: None,
        context_size: None,
        cost: None,
        tool_calls: 0,
        secondary_model: false,
        whole_process: false,
    }
}

/// Which of a session's `models`, each a name and its tokens, is the session's own: the one
/// with the most tokens, the first by name among equals. 0 when there is none.
fn main_model<'a>(models: impl Iterator<Item = (Option<&'a str>, &'a PromptUsage)>) -> usize {
    let total = |tokens: &PromptUsage| tokens.total_tokens.unwrap_or(0);

    models
        .enumerate()
        .max_by(|(_, (a_name, a)), (_, (b_name, b))| {
            total(a).cmp(&total(b)).then_with(|| b_name.cmp(a_name))
        })
        .map_or(0, |(idx, _)| idx)
}

/// The methods of a [`Visitor`] that read a JSON value of another kind than it is after as
/// `$other`, passing over an array's or object's contents without keeping them.
macro_rules! read_others_as {
    ($other:expr; $($kind:ident)+) => {
        $(read_others_as!(@$kind $other);)+
    };
    (@scalars $other:expr) => {
        fn visit_bool<E: Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_i64<E: Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_u64<E: Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_f64<E: Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok($other)
        }
        fn visit_unit<E: Error>(self) -> Result<Self::Value, E> {
            Ok($other)
        }
    };
    (@strings $other:expr) => {
        fn visit_str<E: Error>(self, _: &str) -> Result<Self::Value, E> {
            Ok($other)
        }
    };
    (@arrays $other:expr) => {
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok($other)
        }
    };
    (@objects $other:expr) => {
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok($other)
        }
    };
}

// ---- Claude (`~/.claude/projects/<dir>/*.jsonl`) --------------------------------------------

pub(super) fn scan_claude_projects(projects_dir: &Path, scan: &mut Scan<'_>) {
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
        let first = scan.out.len();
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
            if !kind.is_file() || !is_jsonl(&path) {
                continue;
            }
            let id = file_stem_id(&path, "claude");
            let session = Session {
                id: &id,
                postil_dir: scan.postil_dir,
            };
            let records = cached_claude(&path, &session, false, scan.prev, &mut scan.next);
            scan.out.extend_from_slice(&records);
        }
        // A session read from its `cost-state` already counts every request of its process,
        // its subagents' too: theirs would count twice. (Not every such record has a cost.)
        let priced: HashSet<String> = scan.out[first..]
            .iter()
            .filter(|record| record.whole_process)
            .map(|record| record.run_id.clone())
            .collect();
        for session_dir in sessions_with_subagents {
            let run_id = format!("cli:{}", file_stem_id(&session_dir, "claude"));
            if !priced.contains(&run_id) {
                scan_claude_subagents(&session_dir, scan);
            }
        }
    }
}

/// The transcripts of a session's subagents, `<project>/<session>/subagents/*.jsonl`: their
/// requests are in no line of the session's own file. Each is cached on its own file, and its
/// records carry the session's id and count as more model rows of that session, not as
/// sessions of their own.
fn scan_claude_subagents(session_dir: &Path, scan: &mut Scan<'_>) {
    let Ok(entries) = fs::read_dir(session_dir.join("subagents")) else {
        return;
    };
    let session_id = file_stem_id(session_dir, "claude");
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|k| k.is_file()) || !is_jsonl(&path) {
            continue;
        }
        let session = Session {
            id: &session_id,
            postil_dir: scan.postil_dir,
        };
        let records = cached_claude(&path, &session, true, scan.prev, &mut scan.next);
        scan.out.extend_from_slice(&records);
    }
}

#[derive(Clone, Default)]
pub(super) struct ClaudeAccum {
    cwd: String,
    times: Times,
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
    kind: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    timestamp: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    cwd: Option<Cow<'a, str>>,
    #[serde(
        rename = "requestId",
        default,
        borrow,
        deserialize_with = "str_or_none"
    )]
    request_id: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    message: Option<&'a serde_json::value::RawValue>,
}

#[derive(serde::Deserialize)]
struct ClaudeMessage<'a> {
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    id: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    model: Option<Cow<'a, str>>,
    #[serde(default, deserialize_with = "value_or_none")]
    usage: Option<ClaudeUsage>,
    #[serde(default, deserialize_with = "tool_uses")]
    content: u64,
}

#[derive(serde::Deserialize)]
struct ClaudeUsage {
    #[serde(default, deserialize_with = "value_or_none")]
    input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "value_or_none")]
    cache_read_input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "value_or_none")]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "value_or_none")]
    output_tokens: Option<u64>,
    #[serde(default, deserialize_with = "value_or_none")]
    output_tokens_details: Option<ClaudeOutputDetails>,
}

#[derive(serde::Deserialize)]
struct ClaudeOutputDetails {
    #[serde(default, deserialize_with = "value_or_none")]
    thinking_tokens: Option<u64>,
}

/// A string field, or `None` for any other value, which is skipped without being kept.
fn str_or_none<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Cow<'de, str>>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum StrOrOther<'a> {
        Str(#[serde(borrow)] Cow<'a, str>),
        Other(IgnoredAny),
    }
    Ok(match StrOrOther::<'_>::deserialize(deserializer)? {
        StrOrOther::Str(text) => Some(text),
        StrOrOther::Other(_) => None,
    })
}

/// A typed value `T`, or `None` for any other JSON shape, skipped without failing the line.
fn value_or_none<'de, T: Deserialize<'de>, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum TypedOrOther<T> {
        Typed(T),
        Other(IgnoredAny),
    }
    Ok(match TypedOrOther::<T>::deserialize(deserializer)? {
        TypedOrOther::Typed(value) => Some(value),
        TypedOrOther::Other(_) => None,
    })
}

/// A [`Visitor`] that counts the elements of an array that `.0` says count, and reads any
/// other value as 0.
struct Count<T>(fn(&T) -> bool);

impl<'de, T: Deserialize<'de>> Visitor<'de> for Count<T> {
    type Value = u64;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON array or other value")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<u64, A::Error> {
        let mut count = 0u64;
        while let Some(element) = seq.next_element::<T>()? {
            count += u64::from((self.0)(&element));
        }
        Ok(count)
    }
    read_others_as!(0; scalars strings objects);
}

/// Counts array elements while skipping every item's body without allocating it.
fn seq_len_or_zero<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    deserializer.deserialize_any(Count(|_: &IgnoredAny| true))
}

/// The records of one Claude transcript at `path`, of `session`, read from
/// where `from` stopped (whole when `None`). With `keep`, also the state to go on from next
/// time: as of the end of its last whole line, so a line still being written is read again.
pub(super) fn parse_claude_from(
    path: &Path,
    session: &Session<'_>,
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
    acc.times.add(parsed.timestamp.as_deref());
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
impl<'de> Deserialize<'de> for OptLongClaudeMessage {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct MessageVisitor;
        impl<'de> Visitor<'de> for MessageVisitor {
            type Value = Option<LongClaudeMessage>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("optional message object")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                let message = serde::de::value::MapAccessDeserializer::new(map);
                LongClaudeMessage::deserialize(message).map(Some)
            }
            read_others_as!(None; scalars strings arrays);
        }

        deserializer.deserialize_any(MessageVisitor).map(Self)
    }
}

/// A Claude transcript line too long to hold (a tool call writing a large file, say): what
/// [`read_claude_line`] reads of it, as a short line, its content's blocks read for their
/// kind only and the rest passed over as it streams. `None` when it is not such an object.
fn claude_long_line(line: &mut dyn Read) -> Option<Vec<u8>> {
    #[derive(Default)]
    struct Line {
        kind: Option<String>,
        timestamp: Option<String>,
        cwd: Option<String>,
        request_id: Option<String>,
        message: Option<LongClaudeMessage>,
    }
    impl<'de> Deserialize<'de> for Line {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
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
    let read = Line::deserialize(&mut stream).ok()?;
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
fn string_or_none<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    Ok(str_or_none(deserializer)?.map(Cow::into_owned))
}

struct IsTypeKey(bool);
impl<'de> Deserialize<'de> for IsTypeKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KeyVisitor;
        impl Visitor<'_> for KeyVisitor {
            type Value = bool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a content block field name")
            }
            fn visit_str<E: Error>(self, value: &str) -> Result<bool, E> {
                Ok(value == "type")
            }
        }
        deserializer.deserialize_identifier(KeyVisitor).map(Self)
    }
}

struct IsToolUse(bool);
impl<'de> Deserialize<'de> for IsToolUse {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct KindVisitor;
        impl<'de> Visitor<'de> for KindVisitor {
            type Value = bool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a content block type")
            }
            fn visit_str<E: Error>(self, value: &str) -> Result<bool, E> {
                Ok(value == "tool_use")
            }
            read_others_as!(false; scalars arrays objects);
        }
        deserializer.deserialize_any(KindVisitor).map(Self)
    }
}

struct BlockToolUse(bool);
impl<'de> Deserialize<'de> for BlockToolUse {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BlockVisitor;
        impl<'de> Visitor<'de> for BlockVisitor {
            type Value = bool;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a content block")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<bool, A::Error> {
                let mut is_tool_use = false;
                while let Some(IsTypeKey(is_type)) = map.next_key::<IsTypeKey>()? {
                    if is_type {
                        is_tool_use = map.next_value::<IsToolUse>()?.0;
                    } else {
                        let _ = map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(is_tool_use)
            }
            read_others_as!(false; scalars strings arrays);
        }
        deserializer.deserialize_any(BlockVisitor).map(Self)
    }
}

/// How many of a message's content blocks are tool calls, each block read for its `type`
/// alone and the rest of it (a whole file's text) passed over as it streams without buffering.
/// Non-array content or non-object elements count as zero without failing the message.
fn tool_uses<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    deserializer.deserialize_any(Count(|block: &BlockToolUse| block.0))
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
        .or(acc.times.first)
        .unwrap_or(fallback_ts);
    let duration = u64_of(state, "totalDuration").map_or_else(
        || {
            acc.times
                .last
                .unwrap_or(started_at)
                .saturating_sub(started_at)
        },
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

    let (started_at, ended_at) = acc.times.span(fallback_ts);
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
        let primary_idx = main_model(
            entries
                .iter()
                .map(|(name, tokens, _)| (Some(name.as_str()), tokens)),
        );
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
                    model: Some(model),
                    ended_at: if secondary {
                        self.started_at
                    } else {
                        self.ended_at
                    },
                    cost: cost_usd.map(usd),
                    tool_calls: if secondary {
                        model_tools
                    } else {
                        model_tools.saturating_add(leftover_tools)
                    },
                    secondary_model: secondary,
                    whole_process: self.whole_process,
                    ..session_record(
                        self.agent,
                        self.session_id,
                        self.cwd,
                        self.started_at,
                        tokens,
                    )
                }
            })
            .collect()
    }
}

// ---- Codex (`~/.codex/sessions/**/*.jsonl`) -------------------------------------------------

pub(super) fn scan_codex_dir(dir: &Path, scan: &mut Scan<'_>) {
    walk_codex(dir, 0, scan);
}

fn walk_codex(dir: &Path, depth: u8, scan: &mut Scan<'_>) {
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
            walk_codex(&path, depth + 1, scan);
        } else if kind.is_file() && is_jsonl(&path) {
            let postil_dir = scan.postil_dir;
            let records = cached_resumable(
                &path,
                scan.prev,
                &mut scan.next,
                |fallback_ts, from, keep| {
                    parse_codex_from(&path, postil_dir, fallback_ts, from, keep)
                },
            );
            scan.out.extend_from_slice(&records);
        }
    }
}

/// What every line of a Codex transcript is read for: its kind, its time, and its payload,
/// left unparsed until its kind asks for it. A field of another type than a string reads as
/// absent, as `Value::as_str` would have it.
#[derive(serde::Deserialize)]
struct CodexLine<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "str_or_none")]
    kind: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    timestamp: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    payload: Option<&'a serde_json::value::RawValue>,
}

/// A Codex payload read for its `type` alone: the rest (a tool's whole output, say) is passed
/// over without being copied into a `Value`.
#[derive(serde::Deserialize)]
struct CodexPayloadKind<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "str_or_none")]
    kind: Option<Cow<'a, str>>,
}

/// The `type` of a Codex payload, `None` when it has none or is not an object.
fn codex_payload_kind(payload: &serde_json::value::RawValue) -> Option<Cow<'_, str>> {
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
    times: Times,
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

    let (started_at, ended_at) = acc.times.span(fallback_ts);
    let session_id = file_stem_id(path, "codex");
    let record = LedgerRecord {
        model: acc.model,
        ended_at,
        tool_calls: acc.tool_calls,
        ..session_record("Codex", &session_id, &acc.cwd, started_at, tokens)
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
    acc.times.add(entry.timestamp.as_deref());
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

pub(super) fn scan_grok_projects(sessions_dir: &Path, scan: &mut Scan<'_>) {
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
        if should_skip_cwd(&decoded_dir, scan.postil_dir) {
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
            let postil_dir = scan.postil_dir;
            let records = cached_or_parse(
                &usage_file,
                &companions,
                scan.prev,
                &mut scan.next,
                |fallback_ts| {
                    parse_grok_session(&session_dir, &decoded_dir, postil_dir, fallback_ts)
                },
            );
            scan.out.extend_from_slice(&records);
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
                .unwrap_or_else(|| main_model(out.iter().map(|r| (r.model.as_deref(), &r.tokens))));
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

    let tokens = PromptUsage {
        input_tokens: Some(in_tok),
        output_tokens: Some(out_tok),
        cached_read_tokens: (cache_r > 0).then_some(cache_r),
        cached_write_tokens: (cache_w > 0).then_some(cache_w),
        thought_tokens: (thought > 0).then_some(thought),
        total_tokens: Some(total),
    };

    Some(LedgerRecord {
        model: model.filter(|s| !s.is_empty()).map(str::to_owned),
        cost,
        secondary_model: true,
        ..session_record("Grok", session_id, cwd, started_at, tokens)
    })
}

// ---- Antigravity (`~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/transcript.jsonl`)

#[derive(Clone, Default)]
struct AntigravityAccum {
    cwd: String,
    times: Times,
    tool_calls: u64,
    tool_calls_by_model: BTreeMap<String, u64>,
    by_model: BTreeMap<String, PromptUsage>,
}

/// Lightweight typed projection of an Antigravity transcript line: skips large text,
/// thinking blocks, and tool-call arguments without building a `serde_json::Value` tree.
#[derive(serde::Deserialize)]
struct AntigravityLine<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "str_or_none")]
    entry_type: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    content: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    created_at: Option<Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "str_or_none")]
    model: Option<Cow<'a, str>>,
    #[serde(default, deserialize_with = "value_or_none")]
    input_tokens: Option<u64>,
    #[serde(default, deserialize_with = "value_or_none")]
    cache_read_tokens: Option<u64>,
    #[serde(default, deserialize_with = "value_or_none")]
    output_tokens: Option<u64>,
    #[serde(default, deserialize_with = "seq_len_or_zero")]
    tool_calls: u64,
}

pub(super) fn scan_antigravity_brain(brain_dir: &Path, scan: &mut Scan<'_>) {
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
        let session = Session {
            id: &conv_id,
            postil_dir: scan.postil_dir,
        };
        let records = cached_resumable(
            &transcript,
            scan.prev,
            &mut scan.next,
            |fallback_ts, from, keep| {
                parse_antigravity_from(&transcript, &session, fallback_ts, from, keep)
            },
        );
        scan.out.extend_from_slice(&records);
    }
}

fn parse_antigravity_from(
    path: &Path,
    session: &Session<'_>,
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

    let (started_at, ended_at) = acc.times.span(fallback_ts);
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

    acc.times.add(entry.created_at.as_deref());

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
        #[serde(default, deserialize_with = "value_or_none")]
        input_tokens: Option<u64>,
        #[serde(default, deserialize_with = "value_or_none")]
        cache_read_tokens: Option<u64>,
        #[serde(default, deserialize_with = "value_or_none")]
        output_tokens: Option<u64>,
        #[serde(default, deserialize_with = "seq_len_or_zero")]
        tool_calls: u64,
    }

    let mut capture = PrefixCapture {
        inner: line,
        prefix: Vec::new(),
    };
    let mut stream = serde_json::Deserializer::from_reader(&mut capture);
    let read = Line::deserialize(&mut stream).ok()?;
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
    if let Some((_, rest)) = content.split_once("Command Working Directory:")
        && let Some(line) = rest.lines().next().map(str::trim)
        && line.starts_with('/')
    {
        return Some(line.to_owned());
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
