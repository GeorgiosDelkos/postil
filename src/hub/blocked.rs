//! Blocked issues (owner decision, issue #296): an open issue is blocked while it carries the
//! `blocked` label, while its body says it is "blocked by", "blocked on" or "depends on" an
//! issue that is still open (in its repository or another), or while GitHub's own issue
//! dependencies say an open issue blocks it. The Hub marks such an issue ([`HubItem::blocked_by`])
//! as a full fetch lands: Up next says what it waits for, Autopilot leaves it, and the sync that
//! finds it ready again says so in the events ([`ready_summary`]).
//!
//! What is asked of GitHub is one GraphQL query per full fetch of a repository: its open
//! issues' native blockers, and whether each issue its bodies name is open. What a query found
//! of a named issue is kept ([`BlockerCache`]) for the Hub's sync interval, for every
//! repository's fetch, so an issue named by many, or by issues of several repositories, is
//! asked of once an interval at most.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::github::closing::{is_closing_fence, parse_opening_fence, skip_inline_code_span};
use crate::hub::HubItem;
use crate::lane::WorkKind;
use crate::sync::lock;

/// The label that marks an issue blocked, in any case.
pub(crate) const BLOCKED_LABEL: &str = "blocked";

/// What leads a body's reference to the issue it waits for, in any case.
const PHRASES: [&str; 3] = ["blocked by", "blocked on", "depends on"];

/// The most of an issue's native blockers a query reads.
const MAX_NATIVE_BLOCKERS: usize = 10;

/// The most open issues of a repository whose native blockers a query reads: as many as a
/// sync lists ([`crate::github::LIST_LIMIT`]), the newest.
const MAX_NATIVE_ISSUES: usize = crate::github::LIST_LIMIT;

/// The most issues one body names that count: a body is anyone's text, and naming thousands
/// would make every fetch slow and its query too big for GitHub, which would fail it for every
/// issue of the repository. Past these, the issue is held as blocked by issues not read.
pub(crate) const MAX_NAMED: usize = 20;

/// The most named issues one query asks of: those asked longest ago (never, first) go, so
/// that the rest are asked by the next fetches; one not asked is held as before, or unknown.
const MAX_ASKED: usize = 200;

/// What stands for the issues a body names past [`MAX_NAMED`].
const PAST_NAMED: &str = "issues past the first 20 it names";

/// What stands for an issue's native blockers when no query read them and nothing was known
/// of them before: it is new, and might be blocked.
const UNREAD_DEPENDENCIES: &str = "GitHub's issue dependencies, not read";

/// Where an issue's blocker was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum BlockerSource {
    /// The issue carries the [`BLOCKED_LABEL`].
    Label,
    /// Its body says it is blocked by, or depends on, the issue.
    Reference,
    /// GitHub's issue dependencies say the issue blocks it.
    Dependency,
}

/// What holds an open issue back ([`HubItem::blocked_by`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IssueBlocker {
    pub(crate) source: BlockerSource,
    /// How the blocking issue is named beside the blocked one: `#4` in its repository,
    /// `api#4` in another of its owner, `owner/api#4` in any other; the label's name for a
    /// label.
    pub(crate) reference: String,
    /// The blocking issue's page, none for a label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) url: Option<String>,
    /// Whether the issue could not be read (a repository Postil cannot see, or one on another
    /// host): it counts as open.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) unknown: bool,
}

/// A repository on a GitHub host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RepoId {
    host: String,
    owner: String,
    name: String,
}

impl RepoId {
    /// The repository of an issue or pull request page, `https://<host>/<owner>/<name>/...`.
    pub(crate) fn of_url(url: &str) -> Option<Self> {
        let rest = url
            .strip_prefix("https://")
            .or_else(|| url.strip_prefix("http://"))?;
        let mut parts = rest.split('/');
        let host = parts.next().filter(|host| valid_host(host))?;
        let owner = parts.next().filter(|owner| valid_owner(owner))?;
        let name = parts.next().filter(|name| valid_name(name))?;

        Some(Self {
            host: host.to_ascii_lowercase(),
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }

    fn same(&self, other: &Self) -> bool {
        self.host == other.host
            && self.owner.eq_ignore_ascii_case(&other.owner)
            && self.name.eq_ignore_ascii_case(&other.name)
    }
}

/// An issue a body names, or one GitHub says blocks another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IssueRef {
    repo: RepoId,
    number: u64,
}

impl IssueRef {
    /// The same issue whatever the case its repository is written in.
    fn key(&self) -> String {
        format!(
            "{}/{}/{}#{}",
            self.repo.host, self.repo.owner, self.repo.name, self.number
        )
        .to_ascii_lowercase()
    }

    fn url(&self) -> String {
        format!(
            "https://{}/{}/{}/issues/{}",
            self.repo.host, self.repo.owner, self.repo.name, self.number
        )
    }

    /// How the issue is named beside one of `own`.
    fn said_from(&self, own: &RepoId) -> String {
        if self.repo.same(own) {
            format!("#{}", self.number)
        } else if self.repo.host == own.host && self.repo.owner.eq_ignore_ascii_case(&own.owner) {
            format!("{}#{}", self.repo.name, self.number)
        } else {
            format!("{}/{}#{}", self.repo.owner, self.repo.name, self.number)
        }
    }
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

/// GitHub's owner names: letters, digits and hyphens.
fn valid_owner(owner: &str) -> bool {
    !owner.is_empty()
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// GitHub's repository names: letters, digits, `.`, `-` and `_`, never `.` or `..` alone.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// The issues `body`, that of issue `number` of `own`, says it is blocked by or depends on,
/// each once, in the order named: after "blocked by", "blocked on" or "depends on", one or
/// more of `#N`, `repo#N` (a repository of the same owner), `owner/repo#N` or an issue's URL,
/// joined by commas, "and" or blanks. Code (fenced or inline) and HTML comments (an issue
/// template's hints) say nothing, nor does the issue name itself. At most [`MAX_NAMED`] and
/// one more are given: one more than that many says the body names too many.
pub(crate) fn body_references(body: &str, own: &RepoId, number: u64) -> Vec<IssueRef> {
    let mut out: Vec<IssueRef> = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut in_comment = false;
    for raw in body.lines() {
        if fence.is_none() && (in_comment || raw.contains("<!--")) {
            let line = without_comments(raw, &mut in_comment);
            add_references(&mut out, &line, own, number);
        } else if let Some(open) = fence {
            if is_closing_fence(raw.trim_start(), open) {
                fence = None;
            }
        } else if let Some(open) = parse_opening_fence(raw.trim_start()) {
            fence = Some(open);
        } else {
            add_references(&mut out, raw, own, number);
        }
        if out.len() > MAX_NAMED {
            break;
        }
    }

    out
}

/// Adds to `out` each issue `line` names that is not issue `number` of `own` and not in `out`
/// already, while `out` holds no more than [`MAX_NAMED`].
fn add_references(out: &mut Vec<IssueRef>, line: &str, own: &RepoId, number: u64) {
    for found in line_references(line, own) {
        if out.len() > MAX_NAMED {
            return;
        }
        let itself = found.number == number && found.repo.same(own);
        if !itself && !out.iter().any(|seen| seen.key() == found.key()) {
            out.push(found);
        }
    }
}

/// `line` with what HTML comments hold of it blanked out; `in_comment` says whether one is
/// open as it starts, and is left saying whether one is as it ends.
fn without_comments(line: &str, in_comment: &mut bool) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    loop {
        if *in_comment {
            let Some(end) = rest.find("-->") else {
                return out;
            };
            rest = &rest[end + 3..];
            *in_comment = false;
            out.push(' ');
        } else {
            let Some(start) = rest.find("<!--") else {
                out.push_str(rest);
                return out;
            };
            out.push_str(&rest[..start]);
            rest = &rest[start + 4..];
            *in_comment = true;
        }
    }
}

fn line_references(line: &str, own: &RepoId) -> Vec<IssueRef> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            i = skip_inline_code_span(bytes, i);
            continue;
        }

        let word_start = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        let phrase = word_start
            .then(|| {
                PHRASES.iter().find(|phrase| {
                    line.get(i..i + phrase.len())
                        .is_some_and(|said| said.eq_ignore_ascii_case(phrase))
                })
            })
            .flatten();
        let Some(phrase) = phrase else {
            i += 1;
            continue;
        };
        i += phrase.len();
        if bytes.get(i).is_some_and(u8::is_ascii_alphanumeric) {
            continue;
        }

        i += skip_marks(&line[i..]);
        while let Some((found, used)) = parse_ref(&line[i..], own) {
            out.push(found);
            i += used;
            let joined = skip_joiners(&line[i..]);
            if joined == 0 {
                break;
            }

            i += joined;
        }
    }

    out
}

/// How long the blanks, colons and emphasis marks at the start of `rest` are.
fn skip_marks(rest: &str) -> usize {
    rest.bytes()
        .take_while(|b| matches!(b, b' ' | b'\t' | b':' | b'*' | b'_'))
        .count()
}

/// How long the joiners between two references at the start of `rest` are: blanks, commas,
/// `&`, emphasis marks, and the words "and" and "or".
fn skip_joiners(rest: &str) -> usize {
    let mut at = 0;
    loop {
        let from = at;

        at += rest[at..]
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'\t' | b',' | b'&' | b'*' | b'_'))
            .count();
        if let Some(word) = ["and ", "or "].iter().find(|word| {
            rest.get(at..at + word.len())
                .is_some_and(|said| said.eq_ignore_ascii_case(word))
        }) {
            at += word.len();
        }

        if at == from {
            return at;
        }
    }
}

/// The issue a reference at the start of `rest` names, and how long it is.
fn parse_ref(rest: &str, own: &RepoId) -> Option<(IssueRef, usize)> {
    if let Some(after) = rest.strip_prefix('#') {
        let (number, digits) = issue_number(after)?;
        let found = IssueRef {
            repo: own.clone(),
            number,
        };

        return Some((found, 1 + digits));
    }

    if rest.starts_with("https://") || rest.starts_with("http://") {
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>' | ',' | '*'))
            .unwrap_or(rest.len());
        let url = &rest[..end];
        let repo = RepoId::of_url(url)?;
        let scheme = url.find("://")? + 3;
        let path = &url[scheme..];
        let mut parts = path.splitn(5, '/');
        let (_, _, _, kind, tail) = (
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
            parts.next()?,
        );
        if kind != "issues" && kind != "pull" {
            return None;
        }

        // The whole URL is used, whatever follows the number (a comment's anchor).
        let (number, _) = issue_number(tail)?;

        return Some((IssueRef { repo, number }, url.len()));
    }

    let hash = rest.find('#')?;
    let slug = &rest[..hash];
    let (owner, name) = match slug.split_once('/') {
        Some((owner, name)) => (owner, name),
        None => (own.owner.as_str(), slug),
    };
    if !valid_owner(owner) || !valid_name(name) {
        return None;
    }

    let (number, digits) = issue_number(&rest[hash + 1..])?;
    let repo = RepoId {
        host: own.host.clone(),
        owner: owner.to_owned(),
        name: name.to_owned(),
    };

    Some((IssueRef { repo, number }, hash + 1 + digits))
}

/// The issue number at the start of `rest`, and how many digits it has: one not followed by
/// a letter, a digit or `_` (a URL's may go on, as `/4#issuecomment-1` or `/4/files`).
fn issue_number(rest: &str) -> Option<(u64, usize)> {
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    let next = rest.as_bytes().get(digits);
    if digits == 0 || next.is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_') {
        return None;
    }

    let number = rest[..digits].parse::<u64>().ok().filter(|&n| n >= 1)?;

    Some((number, digits))
}

/// Whether an issue a query asked about is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RefState {
    Open,
    Closed,
    /// It could not be read: its repository is one Postil cannot see, or it is gone.
    Unknown,
}

/// What queries found of the issues bodies named, for every repository's fetch, each kept for
/// the Hub's sync interval; and the hosts whose GraphQL API has no issue dependencies (a GitHub
/// Enterprise Server from before them), not asked for them again while Postil runs.
#[derive(Debug, Default)]
pub(crate) struct BlockerCache {
    states: HashMap<String, (RefState, u64)>,
    no_dependencies: HashSet<String>,
}

impl BlockerCache {
    /// Lets go of what queries found, as the sync interval does.
    #[cfg(test)]
    pub(crate) fn forget(&mut self) {
        self.states.clear();
    }

    fn fresh(&self, found: &IssueRef, now: u64, keep_secs: u64) -> Option<RefState> {
        self.states
            .get(&found.key())
            .filter(|(_, at)| now.saturating_sub(*at) < keep_secs)
            .map(|(state, _)| *state)
    }
}

/// How a fetch asks GitHub ([`mark_blocked`]): `ask(host, query)` runs GraphQL `query` on
/// `host` and gives the reply (its `data` and `errors`), `None` when there is none.
pub(crate) struct Asking<'a, F> {
    pub(crate) ask: F,
    pub(crate) cache: &'a Mutex<BlockerCache>,
    /// How long what a query found is kept: the Hub's sync interval.
    pub(crate) keep_secs: u64,
    pub(crate) now: u64,
}

/// What one query found: each open issue's native blockers (`None` when they were not read),
/// and each named issue's state.
struct Found {
    dependencies: Option<HashMap<u64, Vec<(IssueRef, RefState)>>>,
    /// Whether native blockers were asked for (the host has them), read or not.
    dependencies_asked: bool,
    states: HashMap<String, RefState>,
}

/// Marks each issue of `items`, a repository's, with what blocks it ([`HubItem::blocked_by`]),
/// asking GitHub what is open as `asking` says. What a failed query could not tell is as
/// `prev` (the items before) held it: a blocker GitHub did not answer of is not taken as
/// closed, which would say the issue is ready; one it did not know of before counts as
/// unknown.
pub(crate) fn mark_blocked<F>(
    items: &mut [HubItem],
    prev: &HashMap<(WorkKind, u64), HubItem>,
    asking: Asking<'_, F>,
) where
    F: FnMut(&str, &str) -> Option<Value>,
{
    let Asking {
        mut ask,
        cache,
        keep_secs,
        now,
    } = asking;

    let own = items
        .iter()
        .filter(|item| item.kind == WorkKind::Issue)
        .find_map(|item| RepoId::of_url(&item.url));
    let named: HashMap<u64, Vec<IssueRef>> = own.as_ref().map_or_else(HashMap::new, |own| {
        items
            .iter()
            .filter(|item| item.kind == WorkKind::Issue)
            .map(|item| (item.number, body_references(&item.body, own, item.number)))
            .collect()
    });
    // Past `MAX_NAMED`, what a body names is not asked of: the issue is held blocked instead.
    let asked_of: HashMap<u64, Vec<IssueRef>> = named
        .iter()
        .map(|(number, refs)| (*number, refs.iter().take(MAX_NAMED).cloned().collect()))
        .collect();
    let found = own.as_ref().map(|own| {
        let asking = Asking {
            ask: &mut ask,
            cache,
            keep_secs,
            now,
        };
        ask_github(own, &asked_of, asking)
    });
    for item in items.iter_mut().filter(|item| item.kind == WorkKind::Issue) {
        let before = prev.get(&(item.kind, item.number));
        item.blocked_by = blockers_of(item, own.as_ref(), &named, found.as_ref(), before);
    }
}

/// What GitHub says of `own`'s blockers: its open issues' native ones (when its host has issue
/// dependencies), and the state of each issue `named`, from the cache while it is fresh, else
/// asked. A query that fails answers nothing.
fn ask_github<F>(
    own: &RepoId,
    named: &HashMap<u64, Vec<IssueRef>>,
    asking: Asking<'_, &mut F>,
) -> Found
where
    F: FnMut(&str, &str) -> Option<Value>,
{
    let Asking {
        ask,
        cache,
        keep_secs,
        now,
    } = asking;
    let (known, to_ask, mut dependencies) = {
        let cache = lock(cache);
        let mut known: HashMap<String, RefState> = HashMap::new();
        let mut to_ask: HashMap<String, IssueRef> = HashMap::new();
        for found in named.values().flatten() {
            if found.repo.host != own.host {
                known.insert(found.key(), RefState::Unknown);
            } else if let Some(state) = cache.fresh(found, now, keep_secs) {
                known.insert(found.key(), state);
            } else {
                to_ask.entry(found.key()).or_insert_with(|| found.clone());
            }
        }

        // Those asked longest ago first, never asked before all, at most `MAX_ASKED`; in one
        // order, so the same issues make the same query.
        let mut to_ask: Vec<(u64, String, IssueRef)> = to_ask
            .into_iter()
            .map(|(key, found)| {
                let asked_at = cache.states.get(&key).map_or(0, |(_, at)| *at);
                (asked_at, key, found)
            })
            .collect();
        to_ask.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        to_ask.truncate(MAX_ASKED);
        let mut to_ask: Vec<IssueRef> = to_ask.into_iter().map(|(_, _, found)| found).collect();
        to_ask.sort_by_key(IssueRef::key);

        let dependencies = !cache.no_dependencies.contains(&own.host);
        (known, to_ask, dependencies)
    };
    let mut reply = query_blockers(ask, own, dependencies, &to_ask);
    if dependencies && reply.as_ref().is_some_and(lacks_dependencies) {
        lock(cache).no_dependencies.insert(own.host.clone());
        dependencies = false;
        reply = query_blockers(ask, own, dependencies, &to_ask);
    }

    let mut found = reply.map_or_else(
        || Found {
            dependencies: None,
            dependencies_asked: dependencies,
            states: HashMap::new(),
        },
        |reply| read_reply(&reply, own, dependencies, &to_ask),
    );
    {
        let mut cache = lock(cache);
        for (key, state) in &found.states {
            cache.states.insert(key.clone(), (*state, now));
        }
        for (blocker, state) in found.dependencies.iter().flat_map(|d| d.values().flatten()) {
            cache.states.insert(blocker.key(), (*state, now));
        }
    }
    found.states.extend(known);

    found
}

/// Sends the query for `own`'s blockers (its issues' native ones when `dependencies`, and the
/// state of each of `to_ask`), `None` when there is nothing to ask or no reply.
fn query_blockers<F>(
    ask: &mut F,
    own: &RepoId,
    dependencies: bool,
    to_ask: &[IssueRef],
) -> Option<Value>
where
    F: FnMut(&str, &str) -> Option<Value>,
{
    let query = query_text(own, dependencies, to_ask)?;
    ask(&own.host, &query)
}

/// The GraphQL query for `own`'s blockers, `None` when it would ask nothing. Every name in it
/// was checked to be one GitHub allows, which no quote or brace is in.
fn query_text(own: &RepoId, dependencies: bool, to_ask: &[IssueRef]) -> Option<String> {
    let mut parts = Vec::new();
    if dependencies {
        parts.push(format!(
            "own: repository(owner: \"{}\", name: \"{}\") {{ issues(states: OPEN, first: \
             {MAX_NATIVE_ISSUES}, orderBy: {{field: CREATED_AT, direction: DESC}}) {{ nodes {{ \
             number blockedBy(first: {MAX_NATIVE_BLOCKERS}) {{ nodes {{ number state \
             repository {{ nameWithOwner }} }} }} }} }} }}",
            own.owner, own.name
        ));
    }

    for (index, (repo, numbers)) in by_repository(to_ask).iter().enumerate() {
        let issues: Vec<String> = numbers
            .iter()
            .map(|number| {
                format!(
                    "i{number}: issueOrPullRequest(number: {number}) {{ ... on Issue {{ state }} \
                     ... on PullRequest {{ state }} }}"
                )
            })
            .collect();
        parts.push(format!(
            "r{index}: repository(owner: \"{}\", name: \"{}\") {{ {} }}",
            repo.owner,
            repo.name,
            issues.join(" ")
        ));
    }

    (!parts.is_empty()).then(|| format!("query {{ {} }}", parts.join(" ")))
}

/// `refs` by repository, in the order first named, each number once.
fn by_repository(refs: &[IssueRef]) -> Vec<(RepoId, Vec<u64>)> {
    let mut out: Vec<(RepoId, Vec<u64>)> = Vec::new();
    for found in refs {
        match out.iter_mut().find(|(repo, _)| repo.same(&found.repo)) {
            Some((_, numbers)) if !numbers.contains(&found.number) => numbers.push(found.number),
            Some(_) => {}
            None => out.push((found.repo.clone(), vec![found.number])),
        }
    }
    out
}

/// Whether `reply` failed as a host without issue dependencies fails: no data, and an error
/// that names the field.
fn lacks_dependencies(reply: &Value) -> bool {
    let no_data = reply.get("data").is_none_or(Value::is_null);
    let names_field = reply
        .get("errors")
        .and_then(Value::as_array)
        .is_some_and(|errors| {
            errors.iter().any(|error| {
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .is_some_and(|message| message.contains("blockedBy"))
            })
        });
    no_data && names_field
}

fn state_of(node: &Value) -> RefState {
    match node.get("state").and_then(Value::as_str) {
        Some("OPEN") => RefState::Open,
        Some("CLOSED" | "MERGED") => RefState::Closed,
        _ => RefState::Unknown,
    }
}

/// What `reply` says: the native blockers of `own`'s open issues (when `dependencies` were
/// asked for, and answered), and the state of each of `to_ask`. One whose repository or issue
/// is missing from the data (not found, or not readable) is unknown; with no data at all, the
/// reply answered nothing.
fn read_reply(reply: &Value, own: &RepoId, dependencies: bool, to_ask: &[IssueRef]) -> Found {
    let Some(data) = reply.get("data").filter(|data| data.is_object()) else {
        return Found {
            dependencies: None,
            dependencies_asked: dependencies,
            states: HashMap::new(),
        };
    };
    let native = dependencies
        .then(|| data.get("own")?.get("issues")?.get("nodes")?.as_array())
        .flatten()
        .map(|nodes| {
            nodes
                .iter()
                .filter_map(|node| {
                    let number = node.get("number").and_then(Value::as_u64)?;
                    let blockers = node
                        .get("blockedBy")
                        .and_then(|b| b.get("nodes"))
                        .and_then(Value::as_array)
                        .map_or_else(Vec::new, |nodes| {
                            nodes
                                .iter()
                                .filter_map(|blocker| native_blocker(blocker, own))
                                .collect()
                        });
                    Some((number, blockers))
                })
                .collect()
        });

    let mut states = HashMap::new();
    for (index, (repo, numbers)) in by_repository(to_ask).iter().enumerate() {
        let of_repo = data.get(format!("r{index}")).filter(|r| r.is_object());
        for number in numbers {
            let state = of_repo
                .and_then(|r| r.get(format!("i{number}")))
                .filter(|node| node.is_object())
                .map_or(RefState::Unknown, state_of);
            let found = IssueRef {
                repo: repo.clone(),
                number: *number,
            };
            states.insert(found.key(), state);
        }
    }

    Found {
        dependencies: native,
        dependencies_asked: dependencies,
        states,
    }
}

fn native_blocker(node: &Value, own: &RepoId) -> Option<(IssueRef, RefState)> {
    let number = node.get("number").and_then(Value::as_u64)?;
    let slug = node
        .get("repository")
        .and_then(|r| r.get("nameWithOwner"))
        .and_then(Value::as_str)?;
    let (owner, name) = slug.split_once('/')?;
    if !valid_owner(owner) || !valid_name(name) {
        return None;
    }

    let repo = RepoId {
        host: own.host.clone(),
        owner: owner.to_owned(),
        name: name.to_owned(),
    };

    Some((IssueRef { repo, number }, state_of(node)))
}

/// What blocks `item`, its label first, then what its body names, then GitHub's dependencies,
/// each issue once. A named issue `found` holds no state of (its query failed, or it was not
/// asked of) is as `before` had it, or unknown, and so are the issues past [`MAX_NAMED`]; with
/// dependencies asked for and not read, `before`'s are kept, and a new issue is held by them,
/// unread.
fn blockers_of(
    item: &HubItem,
    own: Option<&RepoId>,
    named: &HashMap<u64, Vec<IssueRef>>,
    found: Option<&Found>,
    before: Option<&HubItem>,
) -> Vec<IssueBlocker> {
    let mut out = Vec::new();
    if let Some(label) = item
        .labels
        .iter()
        .find(|label| label.trim().eq_ignore_ascii_case(BLOCKED_LABEL))
    {
        out.push(IssueBlocker {
            source: BlockerSource::Label,
            reference: label.trim().to_owned(),
            url: None,
            unknown: false,
        });
    }

    let Some(own) = own else {
        return out;
    };

    let held_before = |source: BlockerSource, reference: &str| {
        before
            .into_iter()
            .flat_map(|b| &b.blocked_by)
            .find(|b| b.source == source && b.reference == reference)
            .cloned()
    };

    let refs = named.get(&item.number).map_or(&[][..], Vec::as_slice);
    for found_ref in refs.iter().take(MAX_NAMED) {
        let reference = found_ref.said_from(own);
        let state = found.and_then(|f| f.states.get(&found_ref.key()).copied());
        let blocker = match state {
            Some(RefState::Closed) => continue,
            Some(state) => IssueBlocker {
                source: BlockerSource::Reference,
                reference,
                url: Some(found_ref.url()),
                unknown: state == RefState::Unknown,
            },
            None => held_before(BlockerSource::Reference, &reference).unwrap_or(IssueBlocker {
                source: BlockerSource::Reference,
                reference,
                url: Some(found_ref.url()),
                unknown: true,
            }),
        };
        add_once(&mut out, blocker);
    }

    if refs.len() > MAX_NAMED {
        add_once(&mut out, unread(BlockerSource::Reference, PAST_NAMED));
    }

    if let Some(dependencies) = found.and_then(|f| f.dependencies.as_ref()) {
        for (blocker, state) in dependencies.get(&item.number).into_iter().flatten() {
            if *state == RefState::Closed {
                continue;
            }
            let blocker = IssueBlocker {
                source: BlockerSource::Dependency,
                reference: blocker.said_from(own),
                url: Some(blocker.url()),
                unknown: *state == RefState::Unknown,
            };
            add_once(&mut out, blocker);
        }
    } else if found.is_none_or(|f| f.dependencies_asked) {
        // Asked, not read: what was known before holds, and an issue not seen before might be
        // blocked, and so it is held until a query reads its dependencies, never taken as
        // ready. A host without issue dependencies has none to hold.
        for kept in before
            .into_iter()
            .flat_map(|b| &b.blocked_by)
            .filter(|b| b.source == BlockerSource::Dependency)
        {
            add_once(&mut out, kept.clone());
        }
        if before.is_none() {
            add_once(
                &mut out,
                unread(BlockerSource::Dependency, UNREAD_DEPENDENCIES),
            );
        }
    }

    out
}

/// A blocker that stands for issues not read: no page, unknown.
fn unread(source: BlockerSource, reference: &str) -> IssueBlocker {
    IssueBlocker {
        source,
        reference: reference.to_owned(),
        url: None,
        unknown: true,
    }
}

/// Adds `blocker` to `out` unless an issue blocker of the same issue is there already.
fn add_once(out: &mut Vec<IssueBlocker>, blocker: IssueBlocker) {
    let held = out
        .iter()
        .any(|b| b.source != BlockerSource::Label && b.reference == blocker.reference);
    if !held {
        out.push(blocker);
    }
}

/// What the event of an issue `before` blocked, and ready now, says: which of its blockers
/// closed, that its label was taken off, or, when only issues not read held it, that nothing
/// blocks it.
pub(crate) fn ready_summary(before: &HubItem) -> String {
    let issues: Vec<&str> = before
        .blocked_by
        .iter()
        .filter(|b| b.source != BlockerSource::Label && !(b.unknown && b.url.is_none()))
        .map(|b| b.reference.as_str())
        .collect();
    if !issues.is_empty() {
        return format!("Ready: {} closed", issues.join(", "));
    }

    let labelled = before
        .blocked_by
        .iter()
        .any(|b| b.source == BlockerSource::Label);

    if labelled {
        "Ready: no longer labelled blocked".to_owned()
    } else {
        "Ready: nothing blocks it".to_owned()
    }
}

#[cfg(test)]
mod tests;
