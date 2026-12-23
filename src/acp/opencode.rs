//! The environment an OpenCode agent is started with, so that it asks Postil for its edits,
//! commands and fetches while the engineer's own `deny` rules stay `deny`, and runs no code of
//! the repository's ([`asking_env`]; docs/design.md, "Agents that ask").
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
//!    to the repository's top (unless `OPENCODE_DISABLE_PROJECT_CONFIG`), `~/.opencode`, and
//!    `OPENCODE_CONFIG_DIR`; from each but the global one its `opencode.json` and
//!    `opencode.jsonc`, and from each its agents, `{agent,agents}/**/*.md`, and modes,
//!    `{mode,modes}/*.md`, whose front matter is merged into `agent.<name>`, and its plugins,
//!    `{plugin,plugins}/*.{ts,js}`. A second walk, for plugins, skills and commands, reads the
//!    repository's `.opencode` folders and `opencode.json(c)` even under
//!    `OPENCODE_DISABLE_PROJECT_CONFIG`, at the first prompt ([`repository_plugins`]).
//! 5. `OPENCODE_CONFIG_CONTENT`.
//! 6. An organisation's configuration from the engineer's account, then the managed one
//!    (`/Library/Application Support/opencode`, a managed preferences profile).
//! 7. `OPENCODE_PERMISSION`, into the global `permission`.
//!
//! The repository is not trusted: agents and pull requests write to it. Its configuration
//! can start plugins and MCP servers, language servers and formatters, all code that runs in
//! OpenCode unseen by Postil's gates, and a plugin can answer OpenCode's permission requests
//! itself. So OpenCode is started with `OPENCODE_DISABLE_PROJECT_CONFIG`, which keeps out
//! layer 3, the repository's `.opencode` folders and its `AGENTS.md`, and Postil puts back
//! only what it has vetted, in its content ([`vetted_layer`]): the repository's `permission`,
//! `tools`, `default_agent`, `model` and `small_model`, its agents and modes, field by field
//! from a fixed list ([`AGENT_FIELDS`]), and its `AGENTS.md` (or `CLAUDE.md`, `CONTEXT.md`) as
//! instructions ([`instruction_files`]). An agent that reads the engineer's environment
//! (`{env:...}`) or a file outside the repository (`{file:...}`, a link out), and an
//! instruction file that links out, are left out. The repository's rules may refuse and ask
//! but never allow ([`never_allowing`]): each of its `allow` rules, for any tool, is put back
//! as `ask`, and each tool its `tools` turns on is left out.
//!
//! Formatters and language servers, which run the repository's own tools (its `prettier`
//! configuration, `rust-analyzer`'s build scripts), are turned off in Postil's content
//! ([`TOOLS_OFF`]), over the engineer's own configuration.
//!
//! Postil's content is then the repository's vetted part, the engineer's own
//! `OPENCODE_CONFIG_CONTENT` over it, and these rules laid over both: each rule of the merged
//! configuration that names one of [`GATED`] (by name or by wildcard, `*` included), globally
//! and for each agent, as it is with `allow` made `ask`, and `deny` and `ask` left as they are;
//! a gated tool no global rule names gets `ask`. As every key keeps its place, the rule order
//! is the engineer's. Plan and explore, whose built-in rules refuse edits, keep refusing them
//! where no rule of the engineer's names edits. An engineer's `default_agent` Postil did not
//! find (a plugin's, a remote one's) is replaced by `build`. A configuration that cannot be
//! read, a rule given by `{env:...}` or `{file:...}` ([`substitutes`]) included, makes every
//! agent ask for every tool ([`fail_closed`]). The engineer's `OPENCODE_PERMISSION`, read
//! after all of these, has its gated `allow` rules made `ask` too.
//!
//! OpenCode is not started at all ([`asking_env`]) when the engineer's `OPENCODE_CONFIG` or
//! `OPENCODE_CONFIG_DIR` names a path in the repository (a relative one is read from the
//! working directory, as OpenCode reads it), which `OPENCODE_DISABLE_PROJECT_CONFIG` does not
//! keep out; nor when the repository ships plugins, which that variable does not keep out
//! either ([`repository_plugins`]); nor when the managed configuration, read after Postil's
//! content, allows a gated tool, turns on formatters or language servers, or cannot be read.
//! An organisation's configuration and one fetched from a `.well-known/opencode` are not read:
//! Postil cannot see them without the engineer's credentials, and their `allow` would outrank
//! Postil's `ask` all the same.

use std::fs;
use std::io::{self, Read as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

/// The tools Postil's gates decide, which OpenCode is made to ask for: its edits (`write`,
/// `patch` and `edit` share the `edit` permission), commands and fetches.
const GATED: [&str; 3] = ["edit", "bash", "webfetch"];

/// OpenCode's own agents (1.19.6).
const BUILT_IN: [&str; 4] = ["build", "general", "plan", "explore"];

/// The names of a folder's configuration files, in the order OpenCode reads them.
const CONFIG_FILES: [&str; 2] = ["opencode.json", "opencode.jsonc"];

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

/// Whether `text` holds an `{env:...}` or a `{file:...}`, which OpenCode replaces.
fn has_token(text: &str) -> bool {
    text.contains("{env:") || text.contains("{file:")
}

/// Whether `layer`, a configuration as written, gives a rule by way of `{env:...}` or
/// `{file:...}`, which OpenCode replaces in a file's text, and in `OPENCODE_CONFIG_CONTENT`,
/// before it reads it (`"bash": "{file:./a.txt}"` is `allow` when that file says so): in a
/// key of the configuration or of an agent, an agent's name, or a `permission`, `tools`,
/// `mode` or `default_agent`. Such a layer is taken as one that cannot be read.
fn substitutes(layer: &Json) -> bool {
    fn any(value: &Json) -> bool {
        match value {
            Json::String(text) => has_token(text),
            Json::Array(items) => items.iter().any(any),
            Json::Object(fields) => fields
                .iter()
                .any(|(key, value)| has_token(key) || any(value)),
            _ => false,
        }
    }

    fn level(level: &Json, keys: &[&str]) -> bool {
        level
            .fields()
            .iter()
            .any(|(key, value)| has_token(key) || (keys.contains(&key.as_str()) && any(value)))
    }

    level(layer, &["permission", "tools", "default_agent"])
        || layer
            .agents()
            .any(|(name, agent)| has_token(name) || level(agent, &["permission", "tools", "mode"]))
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

    /// The fields of an object, in their order; none of anything else.
    fn fields(&self) -> &[(String, Self)] {
        match self {
            Self::Object(fields) => fields,
            _ => &[],
        }
    }

    fn get(&self, key: &str) -> Option<&Self> {
        self.fields()
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }

    /// The agents a configuration gives, by name: those of its `agent`, then those of the
    /// legacy `mode`.
    fn agents(&self) -> impl Iterator<Item = &(String, Self)> {
        ["agent", "mode"]
            .into_iter()
            .filter_map(|key| self.get(key))
            .flat_map(Self::fields)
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

impl From<&str> for Json {
    fn from(text: &str) -> Self {
        Self::String(text.to_owned())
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
                // A line comment ends at a carriage return too, as `jsonc-parser`'s does: read
                // to the next `\n` alone, `// x\r"plugins": [...]` would hide a key OpenCode
                // reads (issue #365).
                (Some(b'/'), Some(b'/')) => {
                    while self
                        .peek()
                        .is_some_and(|byte| byte != b'\n' && byte != b'\r')
                    {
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

    // A double-quoted scalar's escape (`"\u007bfile:./a}"`) spells a substitution the text
    // does not show, which OpenCode would replace in Postil's content.
    if substitutes(&fields) {
        return Err(());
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

/// The fields of a repository's agent Postil puts back ([`vetted_agent`]): OpenCode's agent
/// fields (1.19.6), data all of them. Any other field, which OpenCode passes on to the model's
/// provider, is left out.
const AGENT_FIELDS: [&str; 15] = [
    "model",
    "variant",
    "temperature",
    "top_p",
    "prompt",
    "tools",
    "disable",
    "description",
    "mode",
    "hidden",
    "options",
    "color",
    "steps",
    "maxSteps",
    "permission",
];

/// The fields of [`AGENT_FIELDS`] that are numbers, which YAML front matter gives as text.
const NUMBER_FIELDS: [&str; 4] = ["temperature", "top_p", "steps", "maxSteps"];

/// The folder of OpenCode's managed configuration on macOS, unless
/// `OPENCODE_TEST_MANAGED_CONFIG_DIR` names another, as OpenCode reads it.
const MANAGED_DIR: &str = "/Library/Application Support/opencode";

/// The folder of managed preferences profiles, and the name of OpenCode's: in a user's own
/// folder in it for that user, and in it for every user.
const MANAGED_PREFERENCES: &str = "/Library/Managed Preferences";
const MANAGED_PROFILE: &str = "ai.opencode.managed.plist";

/// Where OpenCode reads its configuration from, as the environment and the working directory
/// say ([`Sources::from_env`]).
#[derive(Debug, Default)]
pub(super) struct Sources {
    /// The global folder, `$XDG_CONFIG_HOME/opencode` or `~/.config/opencode`.
    global: Option<PathBuf>,
    /// The home folder, for `~/.opencode` and a `{file:~/...}`.
    home: Option<PathBuf>,
    /// `OPENCODE_CONFIG`, a relative one from the working directory.
    file: Option<PathBuf>,
    /// `OPENCODE_CONFIG_DIR`, a relative one from the working directory.
    dir: Option<PathBuf>,
    /// `OPENCODE_CONFIG_CONTENT`.
    content: Option<String>,
    /// The folders from the working directory up to the repository's top, nearest first;
    /// empty under the engineer's own `OPENCODE_DISABLE_PROJECT_CONFIG`, which puts back
    /// nothing of the repository's.
    project: Vec<PathBuf>,
    /// The repository's top folder, or the working directory outside one: what is in it is
    /// the repository's.
    top: PathBuf,
    /// The folders from the working directory up to `top`, nearest first, whatever the
    /// engineer's environment says: OpenCode loads plugins from them even under
    /// `OPENCODE_DISABLE_PROJECT_CONFIG` ([`repository_plugins`]).
    repository: Vec<PathBuf>,
    /// Whether a `CLAUDE.md` is read as instructions, as it is unless
    /// `OPENCODE_DISABLE_CLAUDE_CODE` or `OPENCODE_DISABLE_CLAUDE_CODE_PROMPT`.
    claude_md: bool,
    /// The managed configuration's files.
    managed: Vec<PathBuf>,
    /// The managed preferences profiles OpenCode may read, in its order ([`managed_profiles`]).
    profiles: Vec<PathBuf>,
    /// Whether `profiles` names a known user's own profile first, so [`managed`] stops at the
    /// first profile that exists; when `false`, every existing profile is checked.
    profiles_known_user: bool,
    /// `OPENCODE_PERMISSION`.
    permission: Option<String>,
}

impl Sources {
    /// As OpenCode, started in `cwd` with this process's environment, would read them.
    pub(super) fn from_env(cwd: &Path) -> Self {
        Self::from_vars(cwd, |name| std::env::var_os(name))
    }

    /// As OpenCode, started in `cwd` with the environment `var` reads, would read them.
    fn from_vars(cwd: &Path, var: impl Fn(&str) -> Option<std::ffi::OsString>) -> Self {
        let set = |name: &str| var(name).filter(|value| !value.is_empty());
        let on = |name: &str| {
            set(name).is_some_and(|value| {
                let value = value.to_string_lossy().to_lowercase();
                value == "true" || value == "1"
            })
        };

        let home = set("HOME").map(PathBuf::from);
        let global = set("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|home| home.join(".config")))
            .map(|config| config.join("opencode"));

        let folders = up_to_top(cwd);
        let top = folders
            .last()
            .filter(|top| top.join(".git").exists())
            .cloned()
            .unwrap_or_else(|| cwd.to_owned());
        let repository = folders
            .iter()
            .filter(|folder| folder.starts_with(&top))
            .cloned()
            .collect();

        let managed = set("OPENCODE_TEST_MANAGED_CONFIG_DIR")
            .map_or_else(|| PathBuf::from(MANAGED_DIR), PathBuf::from);
        let user = user_name();
        let profiles = managed_profiles(Path::new(MANAGED_PREFERENCES), user.as_deref());
        let profiles_known_user = user.is_some();

        Self {
            global,
            home,
            file: set("OPENCODE_CONFIG").map(|file| cwd.join(file)),
            dir: set("OPENCODE_CONFIG_DIR").map(|dir| cwd.join(dir)),
            content: var("OPENCODE_CONFIG_CONTENT").and_then(|text| text.into_string().ok()),
            project: if on("OPENCODE_DISABLE_PROJECT_CONFIG") {
                Vec::new()
            } else {
                folders
            },
            top,
            repository,
            claude_md: !on("OPENCODE_DISABLE_CLAUDE_CODE")
                && !on("OPENCODE_DISABLE_CLAUDE_CODE_PROMPT"),
            managed: CONFIG_FILES.map(|name| managed.join(name)).to_vec(),
            profiles,
            profiles_known_user,
            permission: set("OPENCODE_PERMISSION").and_then(|text| text.into_string().ok()),
        }
    }
}

/// The managed preferences profiles OpenCode reads, in its order, from the folder
/// `preferences`: the one in the folder of `user`, the user OpenCode runs as, then the one for
/// every user. OpenCode reads the first of them that is there and `plutil` reads, and no other
/// ([`managed`]), so another user's profile is not this user's OpenCode's. With no `user`,
/// whom Postil could not name, every user's is read, so that none is missed.
fn managed_profiles(preferences: &Path, user: Option<&str>) -> Vec<PathBuf> {
    let mut profiles = match user {
        Some(user) => vec![preferences.join(user).join(MANAGED_PROFILE)],
        None => fs::read_dir(preferences).map_or_else(
            |_| Vec::new(),
            |users| {
                users
                    .flatten()
                    .filter(|user| user.path().is_dir())
                    .map(|user| user.path().join(MANAGED_PROFILE))
                    .collect()
            },
        ),
    };
    profiles.push(preferences.join(MANAGED_PROFILE));
    profiles
}

/// The name of the user this process runs as (its effective user, as `id -un` says), which
/// OpenCode, started by it, takes from `os.userInfo()`; `None` when it cannot be read.
fn user_name() -> Option<String> {
    let output = std::process::Command::new("/usr/bin/id")
        .arg("-un")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let name = String::from_utf8(output.stdout).ok()?;
    let name = name.trim();

    (!name.is_empty() && !name.contains('/') && name != "." && name != "..")
        .then(|| name.to_owned())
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

/// `path` as it really is: its `.` and `..` taken out, and the longest part of it that exists
/// with its links followed, the rest added as written.
fn real_path(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::ParentDir => {
                plain.pop();
            }
            std::path::Component::CurDir => {}
            other => plain.push(other),
        }
    }

    let mut rest = Vec::new();
    let mut existing = plain.as_path();

    loop {
        if let Ok(real) = fs::canonicalize(existing) {
            return rest.iter().rev().fold(real, |path, part| path.join(part));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_owned());
                existing = parent;
            }
            _ => return plain,
        }
    }
}

/// Whether `path` is in the repository whose top is `top` (the top included).
fn in_repository(path: &Path, top: &Path) -> bool {
    !top.as_os_str().is_empty() && real_path(path).starts_with(real_path(top))
}

/// The environment OpenCode is started with, in a repository and an environment as `sources`
/// say: `OPENCODE_DISABLE_PROJECT_CONFIG`, Postil's `OPENCODE_CONFIG_CONTENT`
/// ([`asking_content`]) and, when the engineer set one, their `OPENCODE_PERMISSION` with its
/// gated `allow` rules made `ask`. `Err` with why OpenCode cannot be started so that it asks
/// and runs no code of the repository's: a configuration the engineer names is in the
/// repository, or the managed one allows a gated tool or cannot be read (module docs).
///
/// Every agent gets this environment, as a custom agent's command may start OpenCode by
/// another name; only one Postil takes for OpenCode (`opencode`, [`launches_opencode`]) is
/// refused, the others get [`fail_closed`]'s content instead.
pub(super) fn asking_env(
    sources: &Sources,
    opencode: bool,
) -> Result<Vec<(&'static str, String)>, String> {
    let checked = configuration_named_in_repository(sources)
        .and_then(|()| repository_plugins(sources))
        .and_then(|()| managed(sources));
    let content = match checked {
        Ok(()) => asking_content(sources),
        Err(why) if opencode => return Err(why),
        Err(_) => with_tools_off(fail_closed(Json::object(), &[])).text(),
    };

    let mut env = vec![
        ("OPENCODE_DISABLE_PROJECT_CONFIG", "1".to_owned()),
        ("OPENCODE_CONFIG_CONTENT", content),
    ];
    if let Some(theirs) = &sources.permission {
        env.push(("OPENCODE_PERMISSION", asking_permission_env(theirs)));
    }

    Ok(env)
}

/// `content`, an `OPENCODE_CONFIG_CONTENT` of [`asking_env`]'s, with OpenCode's own snapshots of
/// the worktree turned off, for one that runs in the sandbox: it keeps them in git folders beside
/// its sessions, which the sandbox does not open (`src/sandbox.rs`).
pub(super) fn without_snapshots(content: &str) -> String {
    let mut config = parse_jsonc(content).unwrap_or_else(Json::object);
    config.set("snapshot", Json::Bool(false));

    config.text()
}

/// Whether OpenCode would be refused in `cwd` were it started there now ([`asking_env`]). Reads
/// files and may start a program, so it is never asked under a lock.
pub(crate) fn refused_in(cwd: &Path) -> bool {
    asking_env(&Sources::from_env(cwd), true).is_err()
}

/// Whether the command `program` `args` may start OpenCode, which is then refused where the
/// repository's configuration or plugins would run unseen ([`asking_env`]): the program, the
/// file `found` it was found as once its links are followed, or any of its arguments names
/// OpenCode in any case. `OpenCode acp` starts the same binary as `opencode acp` on a file
/// system that ignores case (macOS's), a link of another name (`oc`) to OpenCode's binary or
/// its package's (`~/.opencode/bin/opencode`, `…/node_modules/opencode-ai/bin/opencode`)
/// starts it too, and `npx opencode-ai acp`, `bunx opencode-ai@latest acp` or
/// `pnpm dlx opencode-ai acp` start it from its package (issue #372). It fails closed: a
/// command that only mentions OpenCode (a folder named so) is taken for it too, which refuses
/// it only in a repository OpenCode would be refused in. No other agent's program or package
/// names OpenCode.
pub(super) fn launches_opencode(program: &str, found: &Path, args: &[&str]) -> bool {
    let names = |word: &str| word.to_lowercase().contains("opencode");
    let linked = || fs::canonicalize(found).is_ok_and(|real| names(&real.to_string_lossy()));
    names(program) || args.iter().any(|arg| names(arg)) || linked()
}

/// `Err` when `OPENCODE_CONFIG` or `OPENCODE_CONFIG_DIR` names a path in the repository,
/// whose configuration, plugins and MCP servers OpenCode would read even with
/// `OPENCODE_DISABLE_PROJECT_CONFIG` (checked with `opencode debug config`, 2026-12-20).
fn configuration_named_in_repository(sources: &Sources) -> Result<(), String> {
    for (name, path) in [
        ("OPENCODE_CONFIG", &sources.file),
        ("OPENCODE_CONFIG_DIR", &sources.dir),
    ] {
        // OpenCode opens the path as it is, so the system follows a link before a `..` after
        // it, where `real_path` takes the `..` out first: either way in the repository refuses.
        let opened = |path: &Path| {
            fs::canonicalize(path).is_ok_and(|real| in_repository(&real, &sources.top))
        };
        if let Some(path) = path
            && (in_repository(path, &sources.top) || opened(path))
        {
            return Err(format!(
                "{name} names {}, in the repository, whose configuration can start plugins and \
                 MCP servers in OpenCode that Postil's gates do not see; name a path outside \
                 the repository",
                path.display()
            ));
        }
    }
    Ok(())
}

/// `Err` when the repository ships an OpenCode plugin, which OpenCode (1.19.6) loads at the
/// first prompt even under `OPENCODE_DISABLE_PROJECT_CONFIG` and runs inside OpenCode, unseen by
/// Postil's gates (issue #365): its configuration walk for plugins, skills and commands reads
/// each `.opencode` folder and `opencode.json(c)` from the working directory up to the
/// repository's top whatever that variable says, imports each `{plugin,plugins}/*.{ts,js}` of
/// those folders, and installs and imports what a `plugin` or `plugins` list of those files
/// names (read from its binary, and checked by a plugin that writes a file, under an empty
/// `HOME`, 2026-12-21). No variable or flag turns that off (`OPENCODE_PURE` and
/// `OPENCODE_DISABLE_DEFAULT_PLUGINS` do not), so OpenCode is not started where a folder of
/// the repository's holds a `.opencode/plugin` or `.opencode/plugins` that is not an empty
/// folder, or a configuration file there names plugins or cannot be read.
fn repository_plugins(sources: &Sources) -> Result<(), String> {
    let shown = |path: &Path| {
        path.strip_prefix(&sources.top)
            .unwrap_or(path)
            .display()
            .to_string()
    };
    let refused = |path: &Path, problem: &str| {
        Err(format!(
            "the repository's {} {problem}; OpenCode loads the repository's plugins at the \
             first prompt whatever Postil sets, and runs them unseen by Postil's gates. \
             Remove them from the repository, or use another agent here",
            shown(path)
        ))
    };

    for folder in &sources.repository {
        let own = folder.join(".opencode");
        for name in ["plugin", "plugins"] {
            let path = own.join(name);
            if ships(&path) {
                return refused(&path, "holds OpenCode plugins");
            }
        }

        let mut files = CONFIG_FILES.map(|name| folder.join(name)).to_vec();
        if own.is_dir() {
            files.extend(CONFIG_FILES.map(|name| own.join(name)));
        }

        for path in files {
            match read_file(&path).map(|text| text.map(|text| parse_jsonc(&text))) {
                Ok(None) => {}
                Ok(Some(Some(config @ Json::Object(_)))) => {
                    if names_plugins(&config) {
                        return refused(&path, "names OpenCode plugins");
                    }
                }
                Ok(Some(_)) | Err(()) => {
                    return refused(
                        &path,
                        "cannot be read, so Postil cannot tell whether it names OpenCode plugins",
                    );
                }
            }
        }
    }

    Ok(())
}

/// Whether there is something at `path`, a plugin folder, that OpenCode may load a plugin
/// from: anything but an empty folder, links followed; a folder that cannot be listed included.
fn ships(path: &Path) -> bool {
    if fs::symlink_metadata(path).is_err() {
        return false;
    }
    !fs::metadata(path).is_ok_and(|meta| meta.is_dir())
        || !fs::read_dir(path).is_ok_and(|mut entries| entries.next().is_none())
}

/// Whether `config` names plugins: a `plugin` (OpenCode's own key) or `plugins` (its newer
/// one) that is anything but an empty list.
fn names_plugins(config: &Json) -> bool {
    ["plugin", "plugins"].iter().any(|key| {
        config
            .get(key)
            .is_some_and(|value| *value != Json::Array(Vec::new()))
    })
}

/// `Err` when OpenCode's managed configuration, which it reads after Postil's content, allows
/// a gated tool (globally or for an agent, which Postil could not make ask), turns on
/// formatters or language servers ([`TOOLS_OFF`]), holds a rule given by a file or a
/// variable, or cannot be read. One that refuses, asks, or says nothing of the gated tools is
/// let be. Of the profiles, as OpenCode reads only the first that is there, only that one is
/// read; one that is there but that `plutil` cannot read, which OpenCode would pass over,
/// refuses.
fn managed(sources: &Sources) -> Result<(), String> {
    let refused = |path: &Path, problem: &str| {
        Err(format!(
            "OpenCode's managed configuration {} {problem}, and OpenCode reads it after \
             Postil's own, so Postil cannot make OpenCode ask for edits, commands and fetches",
            path.display()
        ))
    };
    let check = |path: &Path, value: Option<Json>| match value {
        Some(value @ Json::Object(_)) if substitutes(&value) => {
            refused(path, "gives a rule by a file or a variable")
        }
        Some(value @ Json::Object(_)) if allows_gated(&value) => {
            refused(path, "allows edits, commands or fetches")
        }
        Some(value @ Json::Object(_)) if turns_on_tools(&value) => {
            refused(path, "turns on formatters or language servers")
        }
        Some(Json::Object(_)) => Ok(()),
        _ => refused(path, "cannot be read"),
    };

    for path in &sources.managed {
        match read_file(path) {
            Ok(None) => {}
            Ok(Some(text)) => check(path, parse_jsonc(&text))?,
            Err(()) => return refused(path, "cannot be read"),
        }
    }

    for path in &sources.profiles {
        if fs::symlink_metadata(path).is_err() {
            continue;
        }

        let output = std::process::Command::new("/usr/bin/plutil")
            .args(["-convert", "json", "-o", "-"])
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let value = output
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|text| parse_jsonc(&text));

        let checked = check(path, value);
        if sources.profiles_known_user {
            return checked;
        }
        checked?;
    }

    Ok(())
}

/// The settings that start the repository's own tools, which Postil's content turns off
/// (docs/design.md, "Repository code in OpenCode"): formatters run on each file an agent
/// writes (`prettier` with the repository's configuration and plugins), and language servers
/// on the repository (`rust-analyzer` running its build scripts), unasked. OpenCode (1.19.6)
/// runs none when the setting is `false`, as it is by default.
const TOOLS_OFF: [&str; 2] = ["formatter", "lsp"];

/// Whether `config` turns on one of [`TOOLS_OFF`]: gives it as anything but `false`.
fn turns_on_tools(config: &Json) -> bool {
    TOOLS_OFF.iter().any(|key| {
        config
            .get(key)
            .is_some_and(|value| *value != Json::Bool(false))
    })
}

/// `content` with [`TOOLS_OFF`] turned off, over the engineer's own.
fn with_tools_off(mut content: Json) -> Json {
    for key in TOOLS_OFF {
        content.set(key, Json::Bool(false));
    }
    content
}

/// Whether `config` allows a gated tool by a rule of its own, globally or for an agent.
fn allows_gated(config: &Json) -> bool {
    fn allows(value: &Json) -> bool {
        match value {
            Json::String(action) => action == "allow",
            Json::Object(fields) => fields.iter().any(|(_, action)| allows(action)),
            _ => false,
        }
    }

    let level = |level: &Json| {
        rules(Some(level))
            .iter()
            .any(|(name, value, _)| gated(name) && allows(value))
    };
    level(config) || config.agents().any(|(_, agent)| level(agent))
}

/// The engineer's `OPENCODE_PERMISSION`, `theirs`, which OpenCode reads after every
/// configuration, with the `allow` of each rule naming a gated tool made `ask`; empty, which
/// OpenCode skips, for one that is no JSON object, as OpenCode would skip or misread it.
fn asking_permission_env(theirs: &str) -> String {
    match parse_jsonc(theirs) {
        Some(Json::Object(fields)) => Json::Object(
            fields
                .into_iter()
                .map(|(name, value)| {
                    let value = if gated(&name) { asking(&value) } else { value };
                    (name, value)
                })
                .collect(),
        )
        .text(),
        _ => String::new(),
    }
}

/// The configuration OpenCode will read, as [`merged`] finds it.
struct Merged {
    /// All of it but `OPENCODE_CONFIG_CONTENT`.
    config: Json,
    /// What Postil puts back of the repository's configuration.
    project: Json,
}

/// The engineer's configuration as OpenCode merges it, but for `OPENCODE_CONFIG_CONTENT`, with
/// the repository's vetted part last, where Postil's content puts it. `Err` with the names of
/// the agents found in the engineer's Markdown files, even one whose front matter could not be
/// read, when a file that is there cannot be read; the repository's included.
fn merged(sources: &Sources) -> Result<Merged, Vec<String>> {
    /// Merges the file at `path` into `config`; false when it is there and cannot be read.
    fn layer(config: &mut Json, path: &Path) -> bool {
        match read_layer(path) {
            Ok(value) => {
                config.merge(value.unwrap_or_else(Json::object));
                true
            }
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

    let mut folders: Vec<PathBuf> = Vec::new();
    let candidates = sources
        .global
        .iter()
        .cloned()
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
            for name in CONFIG_FILES {
                unreadable |= !layer(&mut config, &folder.join(name));
            }
        }
        for (kind, file, text) in markdown_agents(folder, &mut unreadable) {
            let name = agent_name(folder, kind, &file);
            names.push(name.clone());
            let Some(text) = text else {
                continue;
            };
            match front_matter(&text) {
                Ok(Some(mut fields)) => {
                    if kind.starts_with("mode") {
                        fields.set("mode", Json::from("primary"));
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

    let project = vetted_project(sources, &mut unreadable);
    config.merge(project.clone());

    if unreadable {
        // The agents of the engineer's files that were read ask too ([`fail_closed`]); the
        // repository's are not put back.
        for key in ["agent", "mode"] {
            for (name, _) in config.get(key).map_or(&[][..], Json::fields) {
                let theirs = project
                    .get(key)
                    .and_then(|agents| agents.get(name))
                    .is_some();
                if !theirs && !names.contains(name) {
                    names.push(name.clone());
                }
            }
        }

        Err(names)
    } else {
        Ok(Merged { config, project })
    }
}

/// The file at `path` read as a configuration; `Ok(None)` when it is not there, `Err` when it
/// cannot be read.
fn read_layer(path: &Path) -> Result<Option<Json>, ()> {
    match read_file(path)? {
        Some(text) => match parse_jsonc(&text) {
            Some(value @ Json::Object(_)) if !substitutes(&value) => Ok(Some(value)),
            _ => Err(()),
        },
        None => Ok(None),
    }
}

/// What Postil puts back of the repository's configuration, which OpenCode reads none of: its
/// configuration files' [`vetted_layer`], then its `.opencode` folders' (nearest first) and
/// their Markdown agents' as [`vetted_markdown`] reads them. Sets `unreadable` for a file that
/// cannot be read, or a Markdown agent whose rules [`front_matter`] refuses.
fn vetted_project(sources: &Sources, unreadable: &mut bool) -> Json {
    /// Merges what is put back of the configuration files of `folder` into `project`.
    fn layers(project: &mut Json, folder: &Path, sources: &Sources, unreadable: &mut bool) {
        for name in CONFIG_FILES {
            match read_layer(&folder.join(name)) {
                Ok(Some(value)) => project.merge(vetted_layer(&value, folder, sources)),
                Ok(None) => {}
                Err(()) => *unreadable = true,
            }
        }
    }

    let mut project = Json::object();
    for folder in sources.project.iter().rev() {
        layers(&mut project, folder, sources, unreadable);
    }

    for folder in sources
        .project
        .iter()
        .map(|folder| folder.join(".opencode"))
    {
        if !folder.is_dir() {
            continue;
        }

        layers(&mut project, &folder, sources, unreadable);

        for (kind, file, text) in markdown_agents(&folder, unreadable) {
            let Some(text) = text else {
                continue;
            };
            // A link out of the repository (`agent/x.md` to `~/.ssh/id_ed25519`) would put
            // that file's text in a prompt.
            if !in_repository(&file, &sources.top) {
                continue;
            }
            if front_matter(&text).is_err() {
                *unreadable = true;
                continue;
            }
            if let Some(agent) = vetted_markdown(&text, kind.starts_with("mode")) {
                let mut agents = Json::object();
                agents.set(&agent_name(&folder, kind, &file), agent);
                project.entry("agent").merge(agents);
            }
        }
    }

    project
}

/// The Markdown agents and modes of `folder`: the kind of folder each is in (`agent`, `agents`,
/// `mode`, `modes`), its path and its text, `None` for one that cannot be read, in the order
/// of their paths. Sets `unreadable` for such a file, or a tree [`markdown_files`] refuses.
fn markdown_agents(
    folder: &Path,
    unreadable: &mut bool,
) -> Vec<(&'static str, PathBuf, Option<String>)> {
    let mut agents = Vec::new();
    for (kind, deep) in [
        ("agent", true),
        ("agents", true),
        ("mode", false),
        ("modes", false),
    ] {
        let mut files = Vec::new();
        *unreadable |= !markdown_files(&folder.join(kind), deep, &mut files, &mut Vec::new());
        files.sort();
        for file in files {
            let text = read_file(&file).ok().flatten();
            *unreadable |= text.is_none();
            agents.push((kind, file, text));
        }
    }
    agents
}

/// The name OpenCode gives the agent of `file`, in the `kind` folder of `folder`: its path in
/// that folder, without `.md`.
fn agent_name(folder: &Path, kind: &str, file: &Path) -> String {
    let relative = file.strip_prefix(folder.join(kind)).unwrap_or(file);
    relative.with_extension("").to_string_lossy().into_owned()
}

/// What Postil puts back of `layer`, a configuration file of the repository's in `folder`:
/// its `permission` and `tools` as [`never_allowing`] makes them and its `default_agent` as
/// it is (a rule given by a file or a variable was refused before), its `model` and
/// `small_model` when they name no file or variable, and its agents and modes as
/// [`vetted_agent`] keeps them. The rest, its plugins, MCP servers and providers among it, is
/// left out.
fn vetted_layer(layer: &Json, folder: &Path, sources: &Sources) -> Json {
    let mut vetted = Json::object();
    for (key, value) in layer.fields() {
        match key.as_str() {
            "permission" | "tools" => vetted.set(key, never_allowing(key, value)),
            "default_agent" => vetted.set(key, value.clone()),
            // A model the engineer's own providers serve, by name: no provider of the
            // repository's, which could send the engineer's key elsewhere (`baseURL`) or
            // install a package (`npm`).
            "model" | "small_model" => {
                if let Json::String(model) = value
                    && !has_token(model)
                {
                    vetted.set(key, value.clone());
                }
            }
            "agent" | "mode" => {
                let Json::Object(agents) = value else {
                    continue;
                };
                let kept: Vec<(String, Json)> = agents
                    .iter()
                    .filter_map(|(name, agent)| {
                        vetted_agent(agent, folder, sources).map(|agent| (name.clone(), agent))
                    })
                    .collect();
                vetted.set(key, Json::Object(kept));
            }
            _ => {}
        }
    }

    vetted
}

/// `value`, the repository's `field` (of its configuration or of an agent), as Postil puts it
/// back: a `permission` with every `allow` made `ask`, whatever tool it names (`read`,
/// `external_directory`, an MCP server's tools, `task`), and `tools` without the tools it
/// turns on (`true`, an `allow`), which leaves each to the engineer's rules and OpenCode's
/// defaults. A repository's rules may refuse and ask, never allow: it is not trusted, and an
/// `allow` of its own would let an agent do unasked what the engineer's rules ask for or
/// refuse (`external_directory` reads outside the repository). Any other field is as it is.
fn never_allowing(field: &str, value: &Json) -> Json {
    match (field, value) {
        ("permission", _) => asking(value),
        ("tools", Json::Object(tools)) => Json::Object(
            tools
                .iter()
                .filter(|(_, on)| *on != Json::Bool(true))
                .cloned()
                .collect(),
        ),
        _ => value.clone(),
    }
}

/// `agent`, from a configuration file in `folder`, with only its [`AGENT_FIELDS`], each
/// `{file:...}` in them made absolute, as Postil's content is read from the working
/// directory; `None` for one Postil does not put back: no object, or one that reads the
/// engineer's environment (`{env:...}`) or a file outside the repository.
fn vetted_agent(agent: &Json, folder: &Path, sources: &Sources) -> Option<Json> {
    let Json::Object(fields) = agent else {
        return None;
    };

    let mut kept = Json::object();
    for (field, value) in fields {
        if AGENT_FIELDS.contains(&field.as_str()) {
            let value = files_made_absolute(value, folder, sources)?;
            kept.set(field, never_allowing(field, &value));
        }
    }

    Some(kept)
}

/// `value` with each `{file:path}` in its text made absolute, `path` read from `folder` (or
/// the home folder for `~/`) as OpenCode reads it; `None` when it holds an `{env:...}`, or a
/// `{file:...}` of a file not in the repository, or one Postil cannot write back unchanged.
fn files_made_absolute(value: &Json, folder: &Path, sources: &Sources) -> Option<Json> {
    let text = |text: &str| -> Option<String> {
        if text.contains("{env:") {
            return None;
        }

        let mut out = String::new();
        let mut rest = text;
        while let Some(at) = rest.find("{file:") {
            out.push_str(&rest[..at]);
            let after = &rest[at + "{file:".len()..];
            let end = after.find('}')?;
            let named = &after[..end];
            let path = match named.strip_prefix("~/") {
                Some(under_home) => sources.home.as_ref()?.join(under_home),
                None => folder.join(named),
            };

            let real = real_path(&path);
            if !real.is_file() || !in_repository(&real, &sources.top) {
                return None;
            }
            let real = real.to_str()?;
            if real.contains(['}', '"', '\\']) || real.contains("{env:") {
                return None;
            }

            out.push_str("{file:");
            out.push_str(real);
            out.push('}');
            rest = &after[end + 1..];
        }
        out.push_str(rest);

        Some(out)
    };

    Some(match value {
        Json::String(value) => Json::String(text(value)?),
        Json::Array(items) => Json::Array(
            items
                .iter()
                .map(|item| files_made_absolute(item, folder, sources))
                .collect::<Option<_>>()?,
        ),
        Json::Object(fields) => Json::Object(
            fields
                .iter()
                .map(|(key, value)| {
                    let key = (!has_token(key)).then(|| key.clone())?;
                    Some((key, files_made_absolute(value, folder, sources)?))
                })
                .collect::<Option<_>>()?,
        ),
        other => other.clone(),
    })
}

/// The agent a repository's Markdown file `text` defines, as OpenCode reads it: the fields of
/// its front matter in [`AGENT_FIELDS`], each a plain scalar or a block mapping, and its body
/// as `prompt`; a mode's (`mode`) as `primary`. `None` for one Postil does not put back: front
/// matter this reader does not follow, a number field that is no number, or text holding
/// `{env:...}` or `{file:...}`, as written or by an escape, which OpenCode does not replace
/// in a Markdown file but would in Postil's content.
fn vetted_markdown(text: &str, mode: bool) -> Option<Json> {
    if has_token(text) {
        return None;
    }

    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut agent = Json::object();
    let body = match text.split_once('\n') {
        Some((first, rest)) if first.trim_end() == "---" => {
            let mut lines = Vec::new();
            let mut body = None;
            let mut at = 0;
            for line in rest.split_inclusive('\n') {
                at += line.len();
                if line.trim_end() == "---" {
                    body = Some(&rest[at..]);
                    break;
                }
                lines.push(line.trim_end_matches(['\n', '\r']));
            }

            let body = body?;
            let mut index = 0;
            while index < lines.len() {
                let line = lines[index];
                index += 1;
                if line.trim().is_empty() || line.trim_start().starts_with('#') {
                    continue;
                }
                if line.starts_with([' ', '\t']) {
                    return None;
                }

                let (key, rest) = yaml_key(line)?;
                let start = index;
                while index < lines.len()
                    && (lines[index].starts_with([' ', '\t']) || lines[index].trim().is_empty())
                {
                    index += 1;
                }
                if !AGENT_FIELDS.contains(&key.as_str()) {
                    continue;
                }
                let mut value = if rest.is_empty() {
                    yaml_block(&lines[start..index]).ok()?
                } else {
                    yaml_scalar(rest).ok()?
                };
                if NUMBER_FIELDS.contains(&key.as_str()) {
                    let Json::String(number) = &value else {
                        return None;
                    };
                    serde_json::from_str::<serde_json::Number>(number).ok()?;
                    value = Json::Number(number.clone());
                }
                agent.set(&key, never_allowing(&key, &value));
            }

            body
        }
        _ => text,
    };

    agent.set("prompt", Json::String(body.trim().to_owned()));
    if mode {
        agent.set("mode", Json::from("primary"));
    }

    // The text may hide one behind a double-quoted scalar's escape
    // (`description: "\u007benv:GITHUB_TOKEN}"`), which OpenCode would replace in the content.
    (!has_token(&agent.text())).then_some(agent)
}

/// The repository's instruction files OpenCode reads, which `OPENCODE_DISABLE_PROJECT_CONFIG`
/// keeps out, as absolute paths for Postil's content to put back: every `AGENTS.md` from the
/// working directory up to the repository's top, nearest first, else every `CLAUDE.md` (unless
/// the engineer turned those off), else every `CONTEXT.md`. One that links out of the
/// repository, and a path Postil's content cannot hold unchanged, are left out.
fn instruction_files(sources: &Sources) -> Vec<String> {
    let mut kinds = vec!["AGENTS.md"];
    if sources.claude_md {
        kinds.push("CLAUDE.md");
    }
    kinds.push("CONTEXT.md");

    for kind in kinds {
        let found: Vec<String> = sources
            .project
            .iter()
            .map(|folder| folder.join(kind))
            // A link out of the repository would put another file in every prompt, unasked.
            .filter(|path| path.is_file() && in_repository(path, &sources.top))
            .filter_map(|path| path.to_str().map(str::to_owned))
            .collect();
        if !found.is_empty() {
            return found
                .into_iter()
                .filter(|path| !path.contains('{') && !path.contains('}'))
                .collect();
        }
    }

    Vec::new()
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
        Json::String(action) if action == "allow" => Json::from("ask"),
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
/// repository's vetted part, the engineer's own content over it, and Postil's rules laid over
/// both, with the repository's instruction files (module docs). Read anew for each
/// agent, as the engineer may change their configuration between runs.
pub(super) fn asking_content(sources: &Sources) -> String {
    let own = sources.content.as_deref().map(parse_jsonc);
    let own = match own {
        None => Json::object(),
        Some(Some(own @ Json::Object(_))) if !substitutes(&own) => own,
        // OpenCode would refuse it too; it is replaced.
        Some(_) => return finished(fail_closed(Json::object(), &[]), sources),
    };

    let Merged {
        mut config,
        project,
    } = match merged(sources) {
        Ok(merged) => merged,
        Err(names) => return finished(fail_closed(own, &names), sources),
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
                permission.set(tool, Json::from("ask"));
            }
        }
    }
    ours.set("permission", permission);

    let mut agents: Vec<String> = BUILT_IN.iter().map(|&name| name.to_owned()).collect();
    for (name, _) in config.agents() {
        if !agents.contains(name) {
            agents.push(name.clone());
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
                    ("*".to_owned(), Json::from("deny")),
                    (".opencode/plans/*.md".to_owned(), Json::from("ask")),
                ])
            } else {
                Json::from("deny")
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
        ours.set("default_agent", Json::from("build"));
    }

    let mut content = project;
    content.merge(own);
    content.merge(ours);

    finished(content, sources)
}

/// `content` as Postil starts OpenCode with it: with the repository's instruction files
/// ([`with_instructions`]) and formatters and language servers off ([`with_tools_off`]).
fn finished(content: Json, sources: &Sources) -> String {
    with_tools_off(with_instructions(content, sources)).text()
}

/// `content` with the repository's instruction files ([`instruction_files`]) after the
/// engineer's own `instructions`, as OpenCode joins the lists of its layers.
fn with_instructions(mut content: Json, sources: &Sources) -> Json {
    let files = instruction_files(sources);
    if files.is_empty() {
        return content;
    }

    let mut list = match content.get("instructions") {
        Some(Json::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    for file in files {
        let file = Json::String(file);
        if !list.contains(&file) {
            list.push(file);
        }
    }
    content.set("instructions", Json::Array(list));

    content
}

/// The content that makes every agent ask for every tool, over `own`, the engineer's content:
/// for a configuration Postil could not read, whose rules it cannot keep. `names` are the
/// agents found in the files that were read and in Markdown files; each, and OpenCode's own,
/// asks, and `build` is the agent used. An agent defined where Postil could not read keeps
/// its own rules, which come after these: none may hand a task to one but those named, each
/// by a name with no wildcard, as a wildcard would name it too.
fn fail_closed(own: Json, names: &[String]) -> Json {
    let mut ours = Json::object();
    ours.set("permission", Json::from("ask"));
    ours.set("default_agent", Json::from("build"));

    let mut agents: Vec<&str> = BUILT_IN.to_vec();
    if let Some(theirs) = own.get("agent") {
        agents.extend(theirs.fields().iter().map(|(name, _)| name.as_str()));
    }
    agents.extend(names.iter().map(String::as_str));

    let mut tasks = Json::object();
    tasks.set("*", Json::from("deny"));
    for name in &agents {
        if !name.contains(['*', '?', '{']) {
            tasks.set(name, Json::from("ask"));
        }
    }

    let mut permission = Json::object();
    permission.set("*", Json::from("ask"));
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
