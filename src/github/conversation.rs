//! The engineer's part in a conversation on the lines of a pull request: a reply to it, and
//! whether it is resolved.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};

use super::{flag, graphql, inline_id, message_end, resolve_repo, run, text};
use crate::error::{Error, Result};

/// The most characters GitHub takes in a comment.
const MAX_REPLY: usize = 65_536;

/// A conversation on the lines of a pull request, and what the engineer may do in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GhPrThread {
    /// GitHub's id of it, for GraphQL.
    pub(crate) id: String,
    pub(crate) can_reply: bool,
    /// Whether they may resolve it, or, when it is resolved, take that back.
    pub(crate) can_settle: bool,
}

/// Conversations, each with whether it is resolved, by the id of every comment in it.
pub(super) type Threads = HashMap<String, (GhPrThread, bool)>;

/// The conversation `node` of `reviewThreads`, and whether it is resolved.
pub(super) fn thread_of(node: &Value) -> (GhPrThread, bool) {
    let resolved = flag(node, "isResolved");
    let settles = if resolved {
        "viewerCanUnresolve"
    } else {
        "viewerCanResolve"
    };
    let thread = GhPrThread {
        id: text(node, "id"),
        can_reply: flag(node, "viewerCanReply"),
        can_settle: flag(node, settles),
    };

    (thread, resolved)
}

/// Posts `body` as a reply in the conversation of pull request `number` that inline comment
/// `first` ([`super::GhPrComment::id`]) began.
///
/// # Errors
///
/// [`Error::BadRequest`] for a reply without words or longer than GitHub takes, or when `first`
/// names no inline comment; [`Error::GitHub`] when `gh` fails.
pub(crate) fn reply(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    (number, first): (u64, &str),
    body: &str,
) -> Result<()> {
    let body = body.trim();
    if body.is_empty() || body.chars().count() > MAX_REPLY {
        return Err(Error::BadRequest(format!(
            "a reply takes 1 to {MAX_REPLY} characters"
        )));
    }

    let id = first
        .strip_prefix("rc-")
        .and_then(|id| id.parse::<u64>().ok())
        .filter(|id| inline_id(*id) == first)
        .ok_or_else(|| Error::BadRequest(format!("{first:?} is no comment on a line")))?;
    let repo = resolve_repo(program, dir, search_path)?;
    let endpoint = format!("repos/{}/pulls/{number}/comments/{id}/replies", repo.slug);
    let args = [
        "api",
        &endpoint,
        "--hostname",
        &repo.host,
        "--method",
        "POST",
        "--input",
        "-",
    ];
    let input = json!({ "body": body }).to_string();

    run(program, dir, search_path, &args, Some(&input)).map(drop)
}

/// Resolves the conversation `thread` ([`GhPrThread::id`]) of pull request `number`, or opens it
/// again without `resolved`.
///
/// # Errors
///
/// [`Error::BadRequest`] when it is a conversation of another pull request; [`Error::GitHub`] when
/// GitHub does not say that it is so now.
pub(crate) fn settle_thread(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    (number, thread): (u64, &str),
    resolved: bool,
) -> Result<()> {
    let repo = resolve_repo(program, dir, search_path)?;
    // Its id alone would reach a conversation of any repository.
    let query = format!(
        "query {{ node(id: {}) {{ ... on PullRequestReviewThread {{ pullRequest {{ number \
         repository {{ nameWithOwner }} }} }} }} }}",
        Value::from(thread),
    );
    let reply = graphql(program, dir, search_path, &repo.host, &query)?;
    let pull = &reply["data"]["node"]["pullRequest"];
    let slug = pull["repository"]["nameWithOwner"].as_str();
    let is_its_own = pull["number"].as_u64() == Some(number)
        && slug.is_some_and(|slug| slug.eq_ignore_ascii_case(&repo.slug));
    if !is_its_own {
        return Err(refusal(&reply).unwrap_or_else(|| {
            Error::BadRequest(format!("the conversation is not one of #{number}"))
        }));
    }

    let act = if resolved {
        "resolveReviewThread"
    } else {
        "unresolveReviewThread"
    };
    let query = format!(
        "mutation {{ {act}(input: {{ threadId: {} }}) {{ thread {{ isResolved }} }} }}",
        Value::from(thread),
    );
    let reply = graphql(program, dir, search_path, &repo.host, &query)?;
    if reply["data"][act]["thread"]["isResolved"].as_bool() == Some(resolved) {
        return Ok(());
    }

    Err(refusal(&reply).unwrap_or_else(|| Error::GitHub {
        command: "gh api graphql".to_owned(),
        message: "GitHub did not say whether the conversation is resolved".to_owned(),
    }))
}

/// Why GitHub refused what `reply` answers, when it says so.
fn refusal(reply: &Value) -> Option<Error> {
    let why = reply["errors"][0]["message"].as_str()?;

    Some(Error::GitHub {
        command: "gh api graphql".to_owned(),
        message: message_end(why.trim()).into_owned(),
    })
}
