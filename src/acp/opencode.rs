//! The `OPENCODE_CONFIG_CONTENT` an OpenCode agent is started with, so that it asks Postil for
//! its edits, commands and fetches while the engineer's own `deny` rules stay `deny`
//! ([`asking_content`]; docs/design.md, "Agents that ask").
//!
//! OpenCode (1.19.6) allows every tool call by default and asks only where a permission rule
//! says `ask`. Its rules are read last match first, in the order its configuration lists them:
//! its own defaults, each agent's built-in rules, the configuration's global `permission`
//! (and the legacy `tools`, as `allow` or `deny`), then the agent's own. Its configuration is
//! merged from these layers, each over the ones before, objects key by key (a key already
//! there keeps its place, a new one goes last), anything else replaced (read from OpenCode's
//! `Config.loadInstanceState`, and checked with `opencode debug config` and
//! `opencode debug agent` under an empty `HOME` on 2026-12-20):
//!
//! 1. The global configuration: `config.json`, `opencode.json`, `opencode.jsonc` in
//!    `$XDG_CONFIG_HOME/opencode` (`~/.config/opencode`).
//! 2. The file `OPENCODE_CONFIG` names.
//! 3. The repository's `opencode.json` and `opencode.jsonc`, from the top folder down to the
//!    working directory (unless `OPENCODE_DISABLE_PROJECT_CONFIG`).
//! 4. Folders of their own: the global one, each `.opencode` from the working directory up
//!    to the repository's top, `~/.opencode`, and `OPENCODE_CONFIG_DIR`; from each but the
//!    global one its `opencode.json` and `opencode.jsonc`, and from each its agents,
//!    `{agent,agents}/**/*.md`, and modes, `{mode,modes}/*.md`, whose front matter is
//!    merged into `agent.<name>`.
//! 5. `OPENCODE_CONFIG_CONTENT`.
//!
//! Postil's content is the engineer's own `OPENCODE_CONFIG_CONTENT` with these rules laid
//! over it: each rule of the merged configuration that names one of [`GATED`] (by name or by
//! wildcard, `*` included), globally and for each agent, as it is with `allow` made `ask`, and
//! `deny` and `ask` left as they are; a gated tool no global rule names gets `ask`. As every
//! key keeps its place, the rule order is the engineer's. Plan and explore, whose built-in
//! rules refuse edits, keep refusing them where no rule of the engineer's names edits. An
//! engineer's `default_agent` Postil did not find (a plugin's, a remote one's) is replaced by
//! `build`. A configuration that cannot be read, a rule given by `{env:...}` or `{file:...}`
//! ([`substitutes`]) included, makes every agent ask for every tool ([`fail_closed`]).
//!
//! What OpenCode reads after `OPENCODE_CONFIG_CONTENT`, an organisation's configuration from
//! its account and the managed one (`/Library/Application Support/opencode`, a managed
//! preferences profile), and what it fetches from a `.well-known/opencode`, are not read:
//! their `allow` would outrank Postil's `ask` all the same.

use std::fs;
use std::io::{self, Read as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

/// The tools Postil's gates decide, which OpenCode is made to ask for: its edits (`write`,
/// `patch` and `edit` share the `edit` permission), commands and fetches.
const GATED: [&str; 3] = ["edit", "bash", "webfetch"];

/// OpenCode's own agents (1.19.6).
const BUILT_IN: [&str; 4] = ["build", "general", "plan", "explore"];

/// The largest configuration file or agent file read: a larger one, which the repository may
/// hold (or link to `/dev/zero`), is taken as one that cannot be read. Arbitrary: such files
/// hold a few kilobytes.
const MAX_FILE_BYTES: u64 = 1 << 20;

/// The most agent files read from the folders of [`merged`], past which the configuration is
/// taken as one that cannot be read: a repository's links can make a folder's tree endless.
const MAX_AGENT_FILES: usize = 1000;

/// The text of the configuration or agent file at `path`, as OpenCode reads it, links
/// followed; `Ok(None)` when there is none. `Err` for anything but a regular file of UTF-8 up
/// to [`MAX_FILE_BYTES`]: opened without waiting, so that a FIFO the repository holds cannot
/// stop Postil.
fn read_file(path: &Path) -> Result<Option<String>, ()> {
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(crate::standards::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| ())?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(());
    }
    String::from_utf8(bytes).map(Some).map_err(|_| ())
}

/// Whether `layer`, a configuration as written, gives a rule by way of `{env:...}` or
/// `{file:...}`, which OpenCode replaces in a file's text, and in `OPENCODE_CONFIG_CONTENT`,
/// before it reads it (`"bash": "{file:./a.txt}"` is `allow` when that file says so): in a
/// key of the configuration or of an agent, an agent's name, or a `permission`, `tools`,
/// `mode` or `default_agent`. Such a layer is taken as one that cannot be read.
fn substitutes(layer: &Json) -> bool {
    fn has(text: &str) -> bool {
        text.contains("{env:") || text.contains("{file:")
    }
    fn any(value: &Json) -> bool {
        match value {
            Json::String(text) => has(text),
            Json::Array(items) => items.iter().any(any),
            Json::Object(fields) => fields.iter().any(|(key, value)| has(key) || any(value)),
            _ => false,
        }
    }
    fn level(level: &Json, keys: &[&str]) -> bool {
        let Json::Object(fields) = level else {
            return false;
        };
        fields
            .iter()
            .any(|(key, value)| has(key) || (keys.contains(&key.as_str()) && any(value)))
    }
    level(layer, &["permission", "tools", "default_agent"])
        || ["agent", "mode"].iter().any(|key| match layer.get(key) {
            Some(Json::Object(agents)) => agents
                .iter()
                .any(|(name, agent)| has(name) || level(agent, &["permission", "tools", "mode"])),
            _ => false,
        })
}

/// A JSON value that keeps its object's keys in their order, which a rule list's order is
/// (`serde_json`'s objects are sorted).
#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    /// As written: it is only passed on.
    Number(String),
    String(String),
    Array(Vec<Self>),
    Object(Vec<(String, Self)>),
}

impl Json {
    fn object() -> Self {
        Self::Object(Vec::new())
    }

    fn get(&self, key: &str) -> Option<&Self> {
        match self {
            Self::Object(fields) => fields.iter().find(|(name, _)| name == key).map(|(_, v)| v),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text),
            _ => None,
        }
    }

    /// Sets `key` to `value`: in its place when it is there, else last. A value that is no
    /// object is made one first.
    fn set(&mut self, key: &str, value: Self) {
        if !matches!(self, Self::Object(_)) {
            *self = Self::object();
        }
        let Self::Object(fields) = self else {
            unreachable!("made an object above");
        };
        match fields.iter_mut().find(|(name, _)| name == key) {
            Some((_, old)) => *old = value,
            None => fields.push((key.to_owned(), value)),
        }
    }

    /// The object at `key`, made one when it is missing or no object.
    fn entry(&mut self, key: &str) -> &mut Self {
        if !matches!(self.get(key), Some(Self::Object(_))) {
            self.set(key, Self::object());
        }
        let Self::Object(fields) = self else {
            unreachable!("set made it an object");
        };
        let (_, value) = fields
            .iter_mut()
            .find(|(name, _)| name == key)
            .expect("set above");
        value
    }

    /// `over` merged into this value as OpenCode merges its layers: two objects key by key,
    /// a key already there kept in its place; anything else replaced.
    fn merge(&mut self, over: Self) {
        match (self, over) {
            (Self::Object(fields), Self::Object(over)) => {
                for (key, value) in over {
                    match fields.iter_mut().find(|(name, _)| *name == key) {
                        Some((_, old)) => old.merge(value),
                        None => fields.push((key, value)),
                    }
                }
            }
            (this, over) => *this = over,
        }
    }

    fn write(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(value) => out.push_str(if *value { "true" } else { "false" }),
            Self::Number(text) => out.push_str(text),
            Self::String(text) => out.push_str(&quoted(text)),
            Self::Array(items) => {
                out.push('[');
                for (index, item) in items.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Self::Object(fields) => {
                out.push('{');
                for (index, (key, value)) in fields.iter().enumerate() {
                    if index > 0 {
                        out.push(',');
                    }
                    out.push_str(&quoted(key));
                    out.push(':');
                    value.write(out);
                }
                out.push('}');
            }
        }
    }

    fn text(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }
}

/// `text` as a JSON string.
fn quoted(text: &str) -> String {
    serde_json::to_string(text).expect("a string always serializes")
}

/// Reads JSON with comments and trailing commas, as OpenCode reads its configuration files
/// (`jsonc-parser`). `None` when it cannot be read.
fn parse_jsonc(text: &str) -> Option<Json> {
    let mut parser = Parser {
        text: text.as_bytes(),
        at: 0,
    };
    let value = parser.value()?;
    parser.blank();
    (parser.at == parser.text.len()).then_some(value)
}

struct Parser<'a> {
    text: &'a [u8],
    at: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.get(self.at).copied()
    }

    /// Skips white space and comments.
    fn blank(&mut self) {
        loop {
            match (self.peek(), self.text.get(self.at + 1)) {
                (Some(b' ' | b'\t' | b'\n' | b'\r'), _) => self.at += 1,
                (Some(b'/'), Some(b'/')) => {
                    while self.peek().is_some_and(|byte| byte != b'\n') {
                        self.at += 1;
                    }
                }
                (Some(b'/'), Some(b'*')) => {
                    self.at += 2;
                    while self.at < self.text.len() && !self.text[self.at..].starts_with(b"*/") {
                        self.at += 1;
                    }
                    self.at = (self.at + 2).min(self.text.len());
                }
                // A byte order mark, which an editor may write first.
                _ if self.text[self.at..].starts_with("\u{feff}".as_bytes()) => self.at += 3,
                _ => return,
            }
        }
    }

    fn value(&mut self) -> Option<Json> {
        self.blank();
        match self.peek()? {
            b'{' => self.fields(),
            b'[' => self.items(),
            b'"' => self.string().map(Json::String),
            b't' => self.word("true", Json::Bool(true)),
            b'f' => self.word("false", Json::Bool(false)),
            b'n' => self.word("null", Json::Null),
            b'-' | b'0'..=b'9' => {
                let start = self.at;
                while self.peek().is_some_and(|byte| {
                    matches!(byte, b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                }) {
                    self.at += 1;
                }
                let number = std::str::from_utf8(&self.text[start..self.at]).ok()?;
                serde_json::from_str::<serde_json::Number>(number).ok()?;
                Some(Json::Number(number.to_owned()))
            }
            _ => None,
        }
    }

    fn word(&mut self, word: &str, value: Json) -> Option<Json> {
        self.text[self.at..].starts_with(word.as_bytes()).then(|| {
            self.at += word.len();
            value
        })
    }

    fn string(&mut self) -> Option<String> {
        let start = self.at;
        self.at += 1;
        loop {
            match self.peek()? {
                b'"' => break,
                b'\\' => self.at += 2,
                _ => self.at += 1,
            }
        }
        self.at += 1;
        let raw = std::str::from_utf8(self.text.get(start..self.at)?).ok()?;
        serde_json::from_str(raw).ok()
    }

    fn fields(&mut self) -> Option<Json> {
        self.at += 1;
        let mut object = Json::object();
        loop {
            self.blank();
            match self.peek()? {
                b'}' => {
                    self.at += 1;
                    return Some(object);
                }
                b'"' => {}
                _ => return None,
            }
            let key = self.string()?;
            self.blank();
            if self.peek()? != b':' {
                return None;
            }
            self.at += 1;
            // A key given twice keeps its first place and its last value, as in JavaScript.
            object.set(&key, self.value()?);
            self.blank();
            match self.peek()? {
                b',' => self.at += 1,
                b'}' => {}
                _ => return None,
            }
        }
    }

    fn items(&mut self) -> Option<Json> {
        self.at += 1;
        let mut items = Vec::new();
        loop {
            self.blank();
            if self.peek()? == b']' {
                self.at += 1;
                return Some(Json::Array(items));
            }
            items.push(self.value()?);
            self.blank();
            match self.peek()? {
                b',' => self.at += 1,
                b']' => {}
                _ => return None,
            }
        }
    }
}

/// The fields of an agent's Markdown file that decide what it asks for: `permission`,
/// `tools` and `mode`, read from its YAML front matter. `Ok(None)` for a file with no front
/// matter; `Err` when one of those fields is written in a way this reader does not follow
/// (a flow collection, a list, an anchor, a tab), so that the caller fails closed. Every
/// other field is skipped unread.
fn front_matter(text: &str) -> Result<Option<Json>, ()> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next().map(str::trim_end) != Some("---") {
        return Ok(None);
    }
    let mut body = Vec::new();
    for line in lines.by_ref() {
        if line.trim_end() == "---" {
            break;
        }
        body.push(line);
    }
    let mut fields = Json::object();
    let mut index = 0;
    let mut keyed = false;
    while index < body.len() {
        let line = body[index];
        index += 1;
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with([' ', '\t']) {
            // A mapping indented as a whole, which js-yaml reads all the same.
            if !keyed {
                return Err(());
            }
            continue;
        }
        // A line that is no plain `key:` (a flow mapping, a tag, a merge key) may give a field
        // of those three another way.
        let (key, rest) = yaml_key(line).ok_or(())?;
        keyed = true;
        let wanted = matches!(key.as_str(), "permission" | "tools" | "mode");
        let start = index;
        while index < body.len()
            && (body[index].starts_with([' ', '\t']) || body[index].trim().is_empty())
        {
            index += 1;
        }
        if !wanted {
            continue;
        }
        if body[start..index].iter().any(|line| line.contains('\t')) || line.contains('\t') {
            return Err(());
        }
        let value = if rest.is_empty() {
            yaml_block(&body[start..index])?
        } else {
            yaml_scalar(rest)?
        };
        if fields.get(&key).is_some() {
            // js-yaml refuses a key given twice, and OpenCode then skips the file.
            return Err(());
        }
        fields.set(&key, value);
    }
    Ok(Some(fields))
}

/// A YAML mapping's `key: rest` line, `rest` trimmed; `None` for a line that is none, or whose
/// key js-yaml could read as another: one with an escape, YAML's merge key `<<`, or one that
/// starts with an indicator (a tag, an anchor or alias, a complex key, a flow collection).
fn yaml_key(line: &str) -> Option<(String, &str)> {
    let line = line.trim_start();
    let first = line.chars().next()?;
    let (key, rest) = if first == '"' || first == '\'' {
        let end = line[1..].find(first)? + 1;
        let rest = line[end + 1..].trim_start().strip_prefix(':')?;
        let key = &line[1..end];
        if key.contains('\\') {
            return None;
        }
        (key.to_owned(), rest)
    } else if "-?:,[]{}#&*!|>%@`".contains(first) {
        return None;
    } else {
        let colon = line
            .match_indices(':')
            .find(|(at, _)| matches!(line[at + 1..].chars().next(), None | Some(' ')))?
            .0;
        (line[..colon].trim_end().to_owned(), &line[colon + 1..])
    };
    (key != "<<").then(|| (key, strip_comment(rest).trim()))
}

/// `text` without a trailing ` # comment`.
fn strip_comment(text: &str) -> &str {
    let quoted = text.trim_start().starts_with(['"', '\'']);
    match text.find(" #") {
        Some(at) if !quoted => &text[..at],
        _ => text,
    }
}

/// A block mapping of `lines`, all indented, each `key: scalar` or `key:` with a deeper
/// block under it.
fn yaml_block(lines: &[&str]) -> Result<Json, ()> {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let lines: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .collect();
    let Some(first) = lines.first() else {
        return Ok(Json::Null);
    };
    let level = indent(first);
    let mut object = Json::object();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        if indent(line) != level {
            return Err(());
        }
        index += 1;
        let (key, rest) = yaml_key(line).ok_or(())?;
        let start = index;
        while index < lines.len() && indent(lines[index]) > level {
            index += 1;
        }
        let value = if rest.is_empty() {
            yaml_block(&lines[start..index])?
        } else if start == index {
            yaml_scalar(rest)?
        } else {
            return Err(());
        };
        if object.get(&key).is_some() {
            return Err(());
        }
        object.set(&key, value);
    }
    Ok(object)
}

/// A YAML scalar: quoted, or plain (`true` and `false` as booleans, the rest as text).
fn yaml_scalar(text: &str) -> Result<Json, ()> {
    if let Some(inner) = text.strip_prefix('\'') {
        let inner = inner.strip_suffix('\'').ok_or(())?;
        return Ok(Json::String(inner.replace("''", "'")));
    }
    if text.starts_with('"') {
        return serde_json::from_str::<String>(text)
            .map(Json::String)
            .map_err(|_| ());
    }
    if text.starts_with(['{', '[', '&', '*', '!', '|', '>', '-', '@', '`']) {
        return Err(());
    }
    Ok(match text {
        "true" | "True" | "TRUE" => Json::Bool(true),
        "false" | "False" | "FALSE" => Json::Bool(false),
        "null" | "Null" | "NULL" | "~" => Json::Null,
        _ => Json::String(text.to_owned()),
    })
}

/// Where OpenCode reads its configuration from, as the environment and the working directory
/// say ([`Sources::from_env`]).
#[derive(Debug, Default)]
pub(super) struct Sources {
    /// The global folder, `$XDG_CONFIG_HOME/opencode` or `~/.config/opencode`.
    global: Option<PathBuf>,
    /// The home folder, for `~/.opencode`.
    home: Option<PathBuf>,
    /// `OPENCODE_CONFIG`.
    file: Option<PathBuf>,
    /// `OPENCODE_CONFIG_DIR`.
    dir: Option<PathBuf>,
    /// `OPENCODE_CONFIG_CONTENT`.
    content: Option<String>,
    /// The folders from the working directory up to the repository's top, nearest first;
    /// empty under `OPENCODE_DISABLE_PROJECT_CONFIG`.
    project: Vec<PathBuf>,
}

impl Sources {
    /// As OpenCode, started in `cwd` with this process's environment, would read them.
    pub(super) fn from_env(cwd: &Path) -> Self {
        let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        let home = set("HOME").map(PathBuf::from);
        let global = set("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(".config")))
            .map(|config| config.join("opencode"));
        let disabled = set("OPENCODE_DISABLE_PROJECT_CONFIG").is_some_and(|value| {
            let value = value.to_string_lossy().to_lowercase();
            value == "true" || value == "1"
        });
        Self {
            global,
            home,
            file: set("OPENCODE_CONFIG").map(PathBuf::from),
            dir: set("OPENCODE_CONFIG_DIR").map(PathBuf::from),
            content: std::env::var("OPENCODE_CONFIG_CONTENT").ok(),
            project: if disabled { Vec::new() } else { up_to_top(cwd) },
        }
    }
}

/// `cwd` and the folders above it, nearest first, up to the first that holds `.git` (the
/// repository's top, where OpenCode stops), or to the root when none does.
fn up_to_top(cwd: &Path) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for folder in cwd.ancestors() {
        folders.push(folder.to_owned());
        if folder.join(".git").exists() {
            break;
        }
    }
    folders
}

/// The engineer's configuration as OpenCode merges it, but for `OPENCODE_CONFIG_CONTENT`, and
/// the names of the agents found in Markdown files, even one whose front matter could not be
/// read. `Err` with those names when a file that is there cannot be read.
fn merged(sources: &Sources) -> Result<Json, Vec<String>> {
    /// Merges the file at `path` into `config`; false when it is there and cannot be read.
    fn layer(config: &mut Json, path: &Path) -> bool {
        match read_file(path) {
            Ok(Some(text)) => match parse_jsonc(&text) {
                Some(value @ Json::Object(_)) if !substitutes(&value) => {
                    config.merge(value);
                    true
                }
                _ => false,
            },
            Ok(None) => true,
            Err(()) => false,
        }
    }
    let mut config = Json::object();
    let mut names = Vec::new();
    let mut unreadable = false;
    if let Some(global) = &sources.global {
        for name in ["config.json", "opencode.json", "opencode.jsonc"] {
            unreadable |= !layer(&mut config, &global.join(name));
        }
    }
    if let Some(file) = &sources.file {
        unreadable |= !layer(&mut config, file);
    }
    for folder in sources.project.iter().rev() {
        for name in ["opencode.json", "opencode.jsonc"] {
            unreadable |= !layer(&mut config, &folder.join(name));
        }
    }
    let mut folders: Vec<PathBuf> = Vec::new();
    let candidates = sources
        .global
        .iter()
        .cloned()
        .chain(
            sources
                .project
                .iter()
                .map(|folder| folder.join(".opencode")),
        )
        .chain(sources.home.iter().map(|home| home.join(".opencode")))
        .chain(sources.dir.iter().cloned());
    for folder in candidates {
        if !folders.contains(&folder) && folder.is_dir() {
            folders.push(folder);
        }
    }
    for folder in &folders {
        let own = folder.to_string_lossy().ends_with(".opencode");
        if own || sources.dir.as_ref() == Some(folder) {
            for name in ["opencode.json", "opencode.jsonc"] {
                unreadable |= !layer(&mut config, &folder.join(name));
            }
        }
        for (kind, deep) in [
            ("agent", true),
            ("agents", true),
            ("mode", false),
            ("modes", false),
        ] {
            let mut files = Vec::new();
            unreadable |= !markdown_files(&folder.join(kind), deep, &mut files, &mut Vec::new());
            files.sort();
            for file in files {
                let relative = file.strip_prefix(folder.join(kind)).unwrap_or(&file);
                let name = relative.with_extension("").to_string_lossy().into_owned();
                names.push(name.clone());
                let Ok(Some(text)) = read_file(&file) else {
                    unreadable = true;
                    continue;
                };
                match front_matter(&text) {
                    Ok(Some(mut fields)) => {
                        if !deep {
                            fields.set("mode", Json::String("primary".to_owned()));
                        }
                        let mut agents = Json::object();
                        agents.set(&name, fields);
                        config.entry("agent").merge(agents);
                    }
                    Ok(None) => {}
                    Err(()) => unreadable = true,
                }
            }
        }
    }
    if unreadable {
        // The agents of the files that were read ask too ([`fail_closed`]).
        for key in ["agent", "mode"] {
            if let Some(Json::Object(agents)) = config.get(key) {
                names.extend(agents.iter().map(|(name, _)| name.clone()));
            }
        }
        Err(names)
    } else {
        Ok(config)
    }
}

/// The Markdown files in `folder`, and in its subfolders when `deep`. Links are followed, as
/// OpenCode's scan follows them. False for a folder met twice (`seen`, as it really is), as
/// OpenCode reads the agents of a link back up again under longer names, up to a depth of its
/// own, which Postil would miss; and false past [`MAX_AGENT_FILES`].
fn markdown_files(
    folder: &Path,
    deep: bool,
    files: &mut Vec<PathBuf>,
    seen: &mut Vec<PathBuf>,
) -> bool {
    let Ok(real) = fs::canonicalize(folder) else {
        return true;
    };
    if seen.contains(&real) {
        return false;
    }
    seen.push(real);
    let Ok(entries) = fs::read_dir(folder) else {
        return true;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if deep && !markdown_files(&path, deep, files, seen) {
                return false;
            }
        } else if path.extension().is_some_and(|extension| extension == "md") {
            files.push(path);
        }
        if files.len() + seen.len() > MAX_AGENT_FILES {
            return false;
        }
    }
    true
}

/// Whether OpenCode's permission name `pattern` (`*` any run of characters, `?` one) covers
/// `name`.
fn covers(pattern: &str, name: &str) -> bool {
    fn from(pattern: &[u8], name: &[u8]) -> bool {
        match pattern.split_first() {
            None => name.is_empty(),
            Some((b'*', rest)) => (0..=name.len()).any(|skip| from(rest, &name[skip..])),
            Some((b'?', rest)) => !name.is_empty() && from(rest, &name[1..]),
            Some((byte, rest)) => name.first() == Some(byte) && from(rest, &name[1..]),
        }
    }
    from(pattern.as_bytes(), name.as_bytes())
}

/// Whether permission name `pattern` covers a gated tool.
fn gated(pattern: &str) -> bool {
    GATED.iter().any(|tool| covers(pattern, tool))
}

/// `value`, a rule's action or an object of actions by pattern, with `allow` made `ask`.
fn asking(value: &Json) -> Json {
    match value {
        Json::String(action) if action == "allow" => Json::String("ask".to_owned()),
        Json::Object(fields) => Json::Object(
            fields
                .iter()
                .map(|(pattern, action)| (pattern.clone(), asking(action)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// One rule of a level: its permission name, its action (or actions by pattern), and whether
/// it comes from the legacy `tools`.
type Rule = (String, Json, bool);

/// The rules `level` (the configuration, or one agent's) gives, in OpenCode's order: its
/// legacy `tools` (`true` as `allow`, `false` as `deny`; `write`, `patch` and `multiedit` are
/// `edit`), then its `permission`, a key of which takes the place of a `tools` key of the same
/// name. A `permission` that is one action is the rule `*`.
fn rules(level: Option<&Json>) -> Vec<Rule> {
    let mut rules: Vec<Rule> = Vec::new();
    let mut set = |name: &str, value: Json, tools: bool| match rules
        .iter_mut()
        .find(|(known, _, _)| known == name)
    {
        Some(rule) => *rule = (name.to_owned(), value, tools),
        None => rules.push((name.to_owned(), value, tools)),
    };
    let Some(level) = level else {
        return Vec::new();
    };
    if let Some(Json::Object(tools)) = level.get("tools") {
        for (tool, on) in tools {
            let Json::Bool(on) = on else {
                continue;
            };
            let name = match tool.as_str() {
                "write" | "patch" | "multiedit" => "edit",
                other => other,
            };
            let action = if *on { "allow" } else { "deny" };
            set(name, Json::String(action.to_owned()), true);
        }
    }
    match level.get("permission") {
        Some(Json::Object(permission)) => {
            for (name, value) in permission {
                set(name, value.clone(), false);
            }
        }
        Some(action @ Json::String(_)) => set("*", action.clone(), false),
        _ => {}
    }
    rules
}

/// The `permission` Postil lays over `level` (the configuration's, or an agent's), whose
/// rules are `rules`: each rule naming a gated tool, as [`asking`] makes it, in its place;
/// `None` when there is none. A rule of the legacy `tools` is written as a `permission` key,
/// which OpenCode reads after the others: it is left out where a `permission` rule names the
/// same tool, which decides it after the `tools` rule, so that its place cannot change what
/// is refused.
fn asking_permission(level: Option<&Json>, rules: &[Rule]) -> Option<Json> {
    if let Some(action @ Json::String(_)) = level.and_then(|level| level.get("permission")) {
        return Some(asking(action));
    }
    let decided_later = |name: &str| {
        GATED.iter().filter(|tool| covers(name, tool)).any(|tool| {
            rules
                .iter()
                .any(|(other, _, tools)| !tools && covers(other, tool))
        })
    };
    let mut permission = Json::object();
    for (name, value, tools) in rules {
        if gated(name) && !(*tools && decided_later(name)) {
            permission.set(name, asking(value));
        }
    }
    (permission != Json::object()).then_some(permission)
}

/// The `OPENCODE_CONFIG_CONTENT` for an OpenCode agent Postil starts with `sources`: the
/// engineer's own content with Postil's rules laid over it (module docs). Read anew for each
/// agent, as the engineer may change their configuration between runs.
pub(super) fn asking_content(sources: &Sources) -> String {
    let own = sources.content.as_deref().map(parse_jsonc);
    let own = match own {
        None => Json::object(),
        Some(Some(own @ Json::Object(_))) if !substitutes(&own) => own,
        // OpenCode would refuse it too; it is replaced.
        Some(_) => return fail_closed(Json::object(), &[]).text(),
    };
    let mut config = match merged(sources) {
        Ok(config) => config,
        Err(names) => return fail_closed(own, &names).text(),
    };
    config.merge(own.clone());

    let mut ours = Json::object();
    let global = rules(Some(&config));
    let mut permission = asking_permission(Some(&config), &global).unwrap_or_else(Json::object);
    let global_string = matches!(config.get("permission"), Some(Json::String(_)));
    let named = |rules: &[Rule], tool: &str| rules.iter().any(|(name, _, _)| covers(name, tool));
    if !global_string {
        for tool in GATED {
            if !named(&global, tool) {
                permission.set(tool, Json::String("ask".to_owned()));
            }
        }
    }
    ours.set("permission", permission);

    let mut agents: Vec<String> = BUILT_IN.iter().map(|&name| name.to_owned()).collect();
    for key in ["agent", "mode"] {
        if let Some(Json::Object(fields)) = config.get(key) {
            for (name, _) in fields {
                if !agents.contains(name) {
                    agents.push(name.clone());
                }
            }
        }
    }
    for name in &agents {
        // A mode of the legacy `mode` field is an agent of its own there.
        let key = if config
            .get("agent")
            .and_then(|agents| agents.get(name))
            .is_none()
            && config
                .get("mode")
                .and_then(|modes| modes.get(name))
                .is_some()
        {
            "mode"
        } else {
            "agent"
        };
        let level = config.get(key).and_then(|agents| agents.get(name));
        let own_rules = rules(level);
        let mut permission = asking_permission(level, &own_rules);
        let own_string = matches!(
            level.and_then(|level| level.get("permission")),
            Some(Json::String(_))
        );
        // Plan and explore refuse edits by rules of their own, which the global `ask` laid
        // above would outrank: kept where no rule of the engineer's names edits.
        let refuses_edits = matches!(name.as_str(), "plan" | "explore");
        if refuses_edits
            && !global_string
            && !own_string
            && !named(&global, "edit")
            && !named(&own_rules, "edit")
        {
            let edit = if name == "plan" {
                Json::Object(vec![
                    ("*".to_owned(), Json::String("deny".to_owned())),
                    (
                        ".opencode/plans/*.md".to_owned(),
                        Json::String("ask".to_owned()),
                    ),
                ])
            } else {
                Json::String("deny".to_owned())
            };
            permission
                .get_or_insert_with(Json::object)
                .set("edit", edit);
        }
        if let Some(permission) = permission {
            ours.entry(key).entry(name).set("permission", permission);
        }
    }

    let known = |agent: &str| agents.iter().any(|name| name == agent);
    if let Some(chosen) = config.get("default_agent").and_then(Json::as_str)
        && !known(chosen)
    {
        ours.set("default_agent", Json::String("build".to_owned()));
    }
    let mut content = own;
    content.merge(ours);
    content.text()
}

/// The content that makes every agent ask for every tool, over `own`, the engineer's content:
/// for a configuration Postil could not read, whose rules it cannot keep. `names` are the
/// agents found in the files that were read and in Markdown files; each, and OpenCode's own,
/// asks, and `build` is the agent used. An agent defined where Postil could not read keeps
/// its own rules, which come after these: none may hand a task to one but those named, each
/// by a name with no wildcard, as a wildcard would name it too.
fn fail_closed(own: Json, names: &[String]) -> Json {
    let mut ours = Json::object();
    ours.set("permission", Json::String("ask".to_owned()));
    ours.set("default_agent", Json::String("build".to_owned()));
    let mut agents: Vec<&str> = BUILT_IN.to_vec();
    if let Some(Json::Object(fields)) = own.get("agent") {
        agents.extend(fields.iter().map(|(name, _)| name.as_str()));
    }
    agents.extend(names.iter().map(String::as_str));
    let mut tasks = Json::object();
    tasks.set("*", Json::String("deny".to_owned()));
    for name in &agents {
        if !name.contains(['*', '?', '{']) {
            tasks.set(name, Json::String("ask".to_owned()));
        }
    }
    let mut permission = Json::object();
    permission.set("*", Json::String("ask".to_owned()));
    permission.set("task", tasks);
    for name in agents {
        ours.entry("agent")
            .entry(name)
            .set("permission", permission.clone());
    }
    let mut content = own;
    content.merge(ours);
    content
}

#[cfg(test)]
mod tests;
