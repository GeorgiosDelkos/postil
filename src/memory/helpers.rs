//! Pure helpers for `hippius-mem`: CLI execution, TOML backend parsing, recall ranking, and
//! configuration path resolution.

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::hash::Hash;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::client::Recall;
use super::{
    Answer, BackendInfo, BackendKind, MAX_OUTPUT, MemoryId, PROGRAM, RECALL_TEXT_LIMIT, State,
};
use crate::acp::{EnvVariable, McpServer};
use crate::agents;
use crate::child;
use crate::error::{Error, Result};

/// What is kept by key, at most `CAP` entries: a new key past that drops the oldest first.
pub(super) struct Kept<K, V, const CAP: usize> {
    map: HashMap<K, V>,
    /// The keys of `map`, oldest first.
    order: VecDeque<K>,
}

impl<K, V, const CAP: usize> Default for Kept<K, V, CAP> {
    fn default() -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

impl<K: Hash + Eq + Clone, V, const CAP: usize> Kept<K, V, CAP> {
    /// Keeps `value` under `key`. A key already kept keeps its place.
    pub(super) fn insert(&mut self, key: K, value: V) {
        if self.map.insert(key.clone(), value).is_some() {
            return;
        }
        self.order.push_back(key);
        if self.order.len() > CAP
            && let Some(oldest) = self.order.pop_front()
        {
            self.map.remove(&oldest);
        }
    }

    pub(super) fn get<Q: Hash + Eq + ?Sized>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
    {
        self.map.get(key)
    }

    /// Takes the value kept under `key` out.
    pub(super) fn take(&mut self, key: &K) -> Option<V> {
        let value = self.map.remove(key)?;
        self.order.retain(|kept| kept != key);

        Some(value)
    }

    pub(super) fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }

    pub(super) fn len(&self) -> usize {
        self.map.len()
    }
}

impl<K: Hash + Eq + Clone, T: Clone, const CAP: usize> Kept<K, Answer<T>, CAP> {
    /// The answer kept under `key`: a found one stays, a failure is read once.
    pub(super) fn settled(&mut self, key: &K) -> Option<Answer<T>> {
        match self.get(key)? {
            Ok(found) => Some(Ok(found.clone())),
            Err(_) => self.take(key),
        }
    }
}

/// The strong pointers of `recalls` with an id that checks, taken in turn by rank: every
/// recall's best, then every recall's second, and so on, each memory once. One query with many
/// hits then cannot push out another's best.
pub(super) fn strong_by_rank(recalls: &[Recall]) -> Vec<MemoryId> {
    let lists: Vec<Vec<MemoryId>> = recalls
        .iter()
        .map(|recall| {
            recall
                .pointers
                .iter()
                .filter(|pointer| !pointer.weak)
                .filter_map(|pointer| MemoryId::parse(&pointer.id).ok())
                .collect()
        })
        .collect();
    let deepest = lists.iter().map(Vec::len).max().unwrap_or(0);
    let mut ids: Vec<MemoryId> = Vec::new();
    for rank in 0..deepest {
        for id in lists.iter().filter_map(|list| list.get(rank)) {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
    }

    ids
}

/// `text` cut at [`RECALL_TEXT_LIMIT`], on a character boundary.
pub(super) fn cut(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(RECALL_TEXT_LIMIT));
    text
}

pub(super) fn exited(stderr: &str) -> String {
    format!("{PROGRAM} exited{}", last_words(stderr))
}

/// `stderr`, the end of what the server printed there, after a colon; nothing when empty.
pub(super) fn last_words(stderr: &str) -> String {
    if stderr.is_empty() {
        String::new()
    } else {
        format!(": {stderr}")
    }
}

/// What a command exited with, after "exited with": its code, or a signal when it has none.
pub(super) fn exit_words(code: Option<i32>) -> String {
    code.map_or_else(|| "a signal".to_owned(), |code| code.to_string())
}

/// `duration` as the page says it, in whole seconds: every limit here is.
pub(super) fn duration_words(duration: Duration) -> String {
    format!("{} s", duration.as_secs())
}

/// Why team memory cannot be turned on in `state`, or `None` when it is ready.
pub(crate) fn not_ready(state: Option<&State>) -> Option<String> {
    match state {
        Some(State::Ready { .. }) => None,
        None => Some(format!("{PROGRAM} is still being checked")),
        Some(State::Missing) => Some(format!("{PROGRAM} is not installed on PATH")),
        Some(State::Unconfigured { problem: None, .. }) => Some(format!(
            "{PROGRAM} is not set up (set up a trial vault in Settings first)"
        )),
        Some(State::Unconfigured {
            problem: Some(problem),
            ..
        }) => Some(problem.clone()),
    }
}

/// Where a job runs the program: the search path it was found on, which is its `PATH`, and its
/// working directory.
pub(super) struct Place<'a> {
    pub(super) search_path: &'a OsStr,
    pub(super) dir: &'a Path,
}

/// Where the program is on `search_path`, if it is there.
pub(super) fn find(search_path: &OsStr) -> Option<PathBuf> {
    agents::find_program(PROGRAM, search_path)
}

/// The engineer's configuration file (module docs, "Configuration"), from Postil's environment
/// and working directory at launch ([`user_config_from`]).
pub(super) fn user_config() -> std::result::Result<PathBuf, String> {
    user_config_from(
        std::env::var_os("HIPPIUS_MEM_CONFIG"),
        std::env::var_os("XDG_CONFIG_HOME"),
        std::env::var_os("HOME"),
        std::env::current_dir().ok().as_deref(),
    )
}

/// The engineer's configuration file from the values of `HIPPIUS_MEM_CONFIG`,
/// `XDG_CONFIG_HOME` and `HOME`, and Postil's working directory `cwd`: `HIPPIUS_MEM_CONFIG`
/// when it names one, else the global file hippius-mem's `quickstart` writes,
/// `${XDG_CONFIG_HOME:-$HOME/.config}/hippius-mem/hippius-mem.toml`, as hippius-mem resolves
/// both (`resolve_target_path` in `hippius-mem/src/join_bundle.rs`, `global_config_path` in
/// `hippius-mem/src/setup/mcp.rs`, at db9261b); else why there is none.
///
/// Always an absolute path: hippius-mem runs in the project's root or a run's worktree, where
/// a relative one would name a file of the reviewed repository. A relative
/// `HIPPIUS_MEM_CONFIG` is taken from `cwd`, where the engineer set it; a relative
/// `XDG_CONFIG_HOME` or `HOME` is passed over, as the XDG specification says of the first and
/// `files::config_dir` does. A path that is not UTF-8 is refused: hippius-mem reads the
/// variable as UTF-8, and when it cannot, reads the working directory's `hippius-mem.toml`
/// (`from_env_and_file_with_default` in `hippius-mem/src/config.rs`).
pub(super) fn user_config_from(
    config: Option<OsString>,
    xdg_config_home: Option<OsString>,
    home: Option<OsString>,
    cwd: Option<&Path>,
) -> std::result::Result<PathBuf, String> {
    let set = |value: Option<OsString>| {
        value
            .filter(|value| !value.to_string_lossy().trim().is_empty())
            .map(PathBuf::from)
    };
    let path = match set(config) {
        Some(config) if config.is_absolute() => config,
        Some(config) => cwd.map(|cwd| cwd.join(&config)).ok_or_else(|| {
            format!(
                "HIPPIUS_MEM_CONFIG is the relative path {}, and Postil's working directory is \
                 unknown: set it to an absolute path",
                config.display()
            )
        })?,
        None => set(xdg_config_home)
            .filter(|xdg| xdg.is_absolute())
            .or_else(|| {
                set(home)
                    .filter(|home| home.is_absolute())
                    .map(|home| home.join(".config"))
            })
            .ok_or_else(|| {
                "cannot tell where hippius-mem's configuration is: set HOME, or \
                 HIPPIUS_MEM_CONFIG, to an absolute path in the environment Postil starts in"
                    .to_owned()
            })?
            .join("hippius-mem/hippius-mem.toml"),
    };
    if path.to_str().is_none() {
        return Err(format!(
            "hippius-mem's configuration file {} is not UTF-8, which hippius-mem cannot read: \
             name another with HIPPIUS_MEM_CONFIG",
            path.display()
        ));
    }

    Ok(path)
}

/// hippius-mem at `path` as an agent starts it (`session/new`, spike S7): with no argument, the
/// search path as its `PATH`, no colours, and the configuration file `config` (module docs,
/// "Configuration"). The agent starts it in the session's working directory, the run's
/// worktree, whose git origin is the project's: it picks the profile doctor checked. `None`
/// when a path is not UTF-8, which ACP's strings cannot carry.
pub(super) fn stdio_server(path: &Path, search_path: &OsStr, config: &Path) -> Option<McpServer> {
    let variable = |name: &str, value: &OsStr| {
        Some(EnvVariable {
            name: name.to_owned(),
            value: value.to_str()?.to_owned(),
        })
    };
    Some(McpServer {
        name: PROGRAM.to_owned(),
        command: path.to_str()?.to_owned(),
        args: Vec::new(),
        env: vec![
            variable("PATH", search_path)?,
            variable("NO_COLOR", OsStr::new("1"))?,
            variable("HIPPIUS_MEM_CONFIG", config.as_os_str())?,
        ],
    })
}

/// How a run of the program ended.
#[derive(Debug)]
pub(super) enum Outcome {
    /// It closed its output and exited; `code` is `None` when a signal ended it. Each stream
    /// is its text, at most [`MAX_OUTPUT`] bytes of it, without trailing whitespace.
    Exited {
        code: Option<i32>,
        stdout: String,
        stderr: String,
    },
    /// It did not close its output within the limit, and was killed.
    TimedOut,
    NotStarted(io::Error),
}

/// Request parameters for [`Memory::recall_for_hub_repo`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct HubRecallRequest<'a> {
    pub(crate) repo_dir: &'a Path,
    pub(crate) repo_name: Option<&'a str>,
    pub(crate) query: &'a str,
    pub(crate) limit: usize,
    pub(crate) wait_for_check: bool,
}

/// A lightweight team memory hit surfaced on Hub cards and task evaluations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubMemoryHit {
    pub(crate) id: String,
    pub(crate) summary: String,
    #[serde(default)]
    pub(crate) kind: Option<String>,
}

/// Validates a CLI option value passed to `hippius-mem upgrade`: rejects leading `-` (flag
/// injection) and control/newline characters.
pub(super) fn validate_cli_arg(label: &str, raw: &str, required: bool) -> Result<()> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        if required {
            return Err(Error::BadRequest(format!(
                "{label} is required to upgrade to remote S3"
            )));
        }

        return Ok(());
    }
    if trimmed.starts_with('-') {
        return Err(Error::BadRequest(format!(
            "{label} must not start with '-'"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Error::BadRequest(format!(
            "{label} must not contain newlines or control characters"
        )));
    }

    Ok(())
}

/// Strips TOML `#` comments outside single- and double-quoted strings.
pub(super) fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_double => escaped = true,
            '"' if !in_single => in_double = !in_double,
            '\'' if !in_double => in_single = !in_single,
            '#' if !in_double && !in_single => return &line[..idx],
            _ => {}
        }
    }

    line
}

/// Parses non-secret storage metadata (`storage`, `bucket`, `endpoint`) from `hippius-mem.toml`,
/// ignoring unrelated TOML tables such as `[embedding]` or inactive `[profiles.*]`.
pub(super) fn parse_backend_toml(text: &str, config_path: Option<String>) -> BackendInfo {
    let mut kind = BackendKind::Unknown;
    let mut bucket = None;
    let mut endpoint = None;
    let mut section = String::new();

    for raw_line in text.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        if line.starts_with('[') && line.ends_with(']') {
            section = line
                .trim_matches(|c| c == '[' || c == ']')
                .trim()
                .to_ascii_lowercase();
            continue;
        }

        // Only inspect top-level keys or `[storage]` / `[s3]` / `[hippius]` sections.
        if !section.is_empty() && !matches!(section.as_str(), "storage" | "s3" | "hippius") {
            continue;
        }

        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = value.trim().trim_matches('"').trim_matches('\'');
        if val.is_empty() {
            continue;
        }

        match key {
            "storage" | "backend" => {
                if val.eq_ignore_ascii_case("s3") || val.eq_ignore_ascii_case("hippius") {
                    kind = BackendKind::S3;
                } else if val.eq_ignore_ascii_case("local") || val.eq_ignore_ascii_case("fs") {
                    kind = BackendKind::Local;
                }
            }
            "bucket" if bucket.is_none() => bucket = Some(val.to_owned()),
            "endpoint" | "s3_endpoint" if endpoint.is_none() => endpoint = Some(val.to_owned()),
            _ => {}
        }
    }

    if kind == BackendKind::Unknown && bucket.is_some() {
        kind = BackendKind::S3;
    }

    BackendInfo {
        kind,
        bucket,
        endpoint,
        config_path,
    }
}

/// The memory `id`, unless its id does not check or its summary is blank.
fn hub_hit(id: &str, summary: &str, kind: Option<String>) -> Option<HubMemoryHit> {
    let summary = summary.trim();
    (MemoryId::parse(id).is_ok() && !summary.is_empty()).then(|| HubMemoryHit {
        id: id.to_owned(),
        summary: summary.to_owned(),
        kind,
    })
}

/// `hits` in their order, each memory once.
fn distinct(hits: impl Iterator<Item = HubMemoryHit>) -> impl Iterator<Item = HubMemoryHit> {
    let mut seen = HashSet::new();
    hits.filter(move |hit| seen.insert(hit.id.clone()))
}

/// The first `limit` strong memories of `recall`, each once.
pub(super) fn hub_hits(recall: Recall, limit: usize) -> Vec<HubMemoryHit> {
    let strong = recall
        .pointers
        .into_iter()
        .filter(|pointer| !pointer.weak)
        .filter_map(|pointer| hub_hit(pointer.id.trim(), &pointer.summary, pointer.kind));

    distinct(strong).take(limit).collect()
}

/// Parses memory hits from `hippius-mem recall` stdout (handles either JSON or human-readable
/// lines containing `mem_<ULID>`).
pub(super) fn parse_cli_recall(stdout: &str) -> Vec<HubMemoryHit> {
    if let Ok(value) = serde_json::from_str::<Value>(stdout)
        && let Some(pointers) = value.get("pointers").and_then(Value::as_array)
    {
        let strong = pointers
            .iter()
            .filter(|pointer| pointer.get("weak").and_then(Value::as_bool) != Some(true))
            .filter_map(|pointer| {
                let text = |key: &str| pointer.get(key).and_then(Value::as_str);
                let kind = pointer.get("type").or_else(|| pointer.get("kind"));
                let kind = kind.and_then(Value::as_str).map(str::to_owned);

                hub_hit(text("id")?, text("summary")?, kind)
            });

        return distinct(strong).collect();
    }

    distinct(stdout.lines().filter_map(line_hit)).collect()
}

/// The memory a human-readable line names: its first `mem_` id that checks, and the text after
/// it.
fn line_hit(line: &str) -> Option<HubMemoryHit> {
    let mut cursor = line;
    while let Some(pos) = cursor.find("mem_") {
        let after = &cursor[pos..];
        let end = after
            .find(|c: char| c != '_' && !c.is_ascii_alphanumeric())
            .unwrap_or(after.len());
        let (id, rest) = after.split_at(end);
        if MemoryId::parse(id).is_ok() {
            let summary = rest.trim().trim_start_matches([':', '-', ']', ')', '·']);

            return hub_hit(id, summary, None);
        }

        cursor = &after["mem_".len()..];
    }

    None
}

pub(super) fn run(command: Command, timeout: Duration, children: &Mutex<child::Groups>) -> Outcome {
    run_with_stdin(command, None, timeout, children)
}

/// Runs `command` for at most `timeout` ([`child::run`]), its standard input `input`. Its
/// group is in `children` while it runs, so the window's close ends it, and what it left
/// running in the group is killed once its output closed.
pub(super) fn run_with_stdin(
    mut command: Command,
    input: Option<&[u8]>,
    timeout: Duration,
    children: &Mutex<child::Groups>,
) -> Outcome {
    let limits = child::Limits {
        timeout,
        stdout: child::Keep::Head(MAX_OUTPUT),
        stderr: Some(child::Keep::Head(MAX_OUTPUT)),
        end_group: true,
    };
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim_end().to_owned();
    match child::run(&mut command, input, &limits, Some(children)) {
        child::Outcome::NotStarted(error) => Outcome::NotStarted(error),
        child::Outcome::TimedOut => Outcome::TimedOut,
        child::Outcome::Exited(exit) => Outcome::Exited {
            code: exit.status.and_then(|status| status.code()),
            stdout: text(&exit.stdout),
            stderr: text(&exit.stderr),
        },
    }
}
