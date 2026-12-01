//! Pull requests on GitHub, through GitHub's `gh` command (docs/design.md, "Ending a thread").
//! `gh` keeps the engineer's sign-in, finds the repository from the checkout's remotes, and
//! knows GitHub Enterprise hosts; Postil holds no token of its own.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::io::{self, Read, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::agents;
use crate::error::{Error, Result};
use crate::thread::PullState;

/// Hard bound on any `gh` CLI subprocess so stalled network calls cannot wedge worker threads.
const GH_TIMEOUT: Duration = Duration::from_secs(45);
/// Maximum bytes read from `gh` stdout/stderr.
const MAX_GH_OUTPUT: u64 = 16 * 1024 * 1024;

/// A pull request to open with [`create`].
#[derive(Debug)]
pub(crate) struct NewPullRequest<'a> {
    /// The branch it merges into.
    pub(crate) base: &'a str,
    /// The branch it brings, pushed already.
    pub(crate) head: &'a str,
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
}

/// Opens `new` as a draft pull request with `gh` at `program`, run in the checkout `dir` with
/// `search_path` as `PATH`, and returns its URL. A draft: the engineer reads it on GitHub and
/// marks it ready there.
///
/// # Errors
///
/// [`Error::GitHub`] with `gh`'s message: not signed in, a head branch not on the remote, one
/// with an open pull request already.
pub(crate) fn create(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    new: &NewPullRequest<'_>,
) -> Result<String> {
    let args = [
        "pr",
        "create",
        "--draft",
        "--base",
        new.base,
        "--head",
        new.head,
        "--title",
        new.title,
        "--body-file",
        "-",
    ];
    match run(program, dir, search_path, &args, Some(new.body)) {
        // `gh pr create` prints the URL on its last line.
        Ok(printed) => pull_request_url(&printed).ok_or_else(|| Error::GitHub {
            command: "gh pr create".to_owned(),
            message: format!("it printed no pull request URL: {printed}"),
        }),
        // One the record lacks (a write that failed, a quit, another window): gh names it
        // ("a pull request for branch ... already exists:" and the URL), and it is the one.
        Err(Error::GitHub { command, message }) if message.contains("already exists") => {
            pull_request_url(&message).ok_or(Error::GitHub { command, message })
        }
        Err(error) => Err(error),
    }
}

/// The last line of `text` that is a pull request's URL: `https://` and `/pull/`. Only such a
/// line is kept, since the page opens it in the browser.
fn pull_request_url(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with("https://") && line.contains("/pull/"))
        .map(str::to_owned)
}

/// The state and draft flag of the pull request at `url`, read with `gh` as [`create`] runs it.
///
/// # Errors
///
/// [`Error::GitHub`] with `gh`'s message, or for a state it does not know.
pub(crate) fn state(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    url: &str,
) -> Result<(PullState, Option<bool>)> {
    let args = ["pr", "view", url, "--json", "state,isDraft"];
    let printed = run(program, dir, search_path, &args, None)?;
    let trimmed = printed.trim();
    if trimmed.starts_with('{') {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawState {
            state: String,
            #[serde(default)]
            is_draft: Option<bool>,
        }
        let parsed: RawState = serde_json::from_str(trimmed).map_err(|source| Error::GitHub {
            command: "gh pr view".to_owned(),
            message: format!("invalid JSON: {source}"),
        })?;
        let pull_state = parse_pull_state(&parsed.state)?;
        return Ok((pull_state, parsed.is_draft));
    }
    Ok((parse_pull_state(trimmed)?, None))
}

fn parse_pull_state(raw: &str) -> Result<PullState> {
    match raw {
        "OPEN" => Ok(PullState::Open),
        "MERGED" => Ok(PullState::Merged),
        "CLOSED" => Ok(PullState::Closed),
        other => Err(Error::GitHub {
            command: "gh pr view".to_owned(),
            message: format!("unknown state {other:?}"),
        }),
    }
}

/// An open GitHub issue returned by `gh issue list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GhIssue {
    pub(crate) number: u64,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) body: String,
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) labels: Vec<String>,
    #[serde(default)]
    pub(crate) assignees: Vec<String>,
    #[serde(default)]
    pub(crate) author: String,
    #[serde(default)]
    pub(crate) created_at: String,
    #[serde(default)]
    pub(crate) updated_at: String,
    #[serde(default)]
    pub(crate) comments_count: usize,
}

/// Maximum bytes returned for a failed GitHub Actions check log so prompts stay bounded.
const MAX_CHECK_LOG_BYTES: usize = 48 * 1024;

/// A single CI check or status context on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GhCheck {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) conclusion: String,
    #[serde(default)]
    pub(crate) details_url: String,
    #[serde(default)]
    pub(crate) workflow_name: String,
}

impl GhCheck {
    /// Whether this check failed or errored.
    pub(crate) fn is_failing(&self) -> bool {
        let state = if self.conclusion.is_empty() {
            self.status.as_str()
        } else {
            self.conclusion.as_str()
        };
        matches!(
            state,
            "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED" | "STARTUP_FAILURE"
        )
    }
}

/// One existing review or conversation comment on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GhPrComment {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) author: String,
    pub(crate) body: String,
    #[serde(default)]
    pub(crate) path: Option<String>,
    #[serde(default)]
    pub(crate) line: Option<u64>,
    #[serde(default)]
    pub(crate) created_at: String,
    #[serde(default)]
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) is_review_comment: bool,
}

/// Full pull request detail for the manual PR diff viewer (`GET /api/pr/diff`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GhPrDetail {
    pub(crate) number: u64,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) url: String,
    pub(crate) state: String,
    pub(crate) is_draft: bool,
    pub(crate) base_ref: String,
    pub(crate) head_ref: String,
    pub(crate) head_oid: String,
    pub(crate) diff: String,
    pub(crate) checks: Vec<GhCheck>,
    pub(crate) comments: Vec<GhPrComment>,
}

/// Merge strategy for [`pr_merge`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MergeMethod {
    #[default]
    Squash,
    Merge,
    Rebase,
}

impl MergeMethod {
    fn cli_flag(self) -> &'static str {
        match self {
            Self::Squash => "--squash",
            Self::Merge => "--merge",
            Self::Rebase => "--rebase",
        }
    }
}

/// Extracts a GitHub Actions workflow run id from a check `detailsUrl`
/// (`.../actions/runs/<id>/...`).
pub(crate) fn extract_actions_run_id(details_url: &str) -> Option<String> {
    let (_, tail) = details_url.split_once("/actions/runs/")?;
    let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        None
    } else {
        Some(digits)
    }
}

/// An open GitHub pull request returned by `gh pr list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GhPr {
    pub(crate) number: u64,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) body: String,
    pub(crate) url: String,
    #[serde(default)]
    pub(crate) labels: Vec<String>,
    #[serde(default)]
    pub(crate) assignees: Vec<String>,
    #[serde(default)]
    pub(crate) author: String,
    #[serde(default)]
    pub(crate) head_ref: String,
    #[serde(default)]
    pub(crate) head_oid: String,
    #[serde(default)]
    pub(crate) base_ref: String,
    #[serde(default)]
    pub(crate) is_draft: bool,
    #[serde(default)]
    pub(crate) mergeable: String,
    #[serde(default)]
    pub(crate) review_decision: String,
    #[serde(default)]
    pub(crate) checks_state: String,
    #[serde(default)]
    pub(crate) checks: Vec<GhCheck>,
    #[serde(default)]
    pub(crate) additions: u64,
    #[serde(default)]
    pub(crate) deletions: u64,
    #[serde(default)]
    pub(crate) changed_files: u64,
    #[serde(default)]
    pub(crate) created_at: String,
    #[serde(default)]
    pub(crate) updated_at: String,
}

/// Which side of a unified diff an inline PR review comment attaches to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub(crate) enum PrCommentSide {
    #[default]
    Right,
    Left,
}

impl PrCommentSide {
    fn as_api_str(self) -> &'static str {
        match self {
            Self::Right => "RIGHT",
            Self::Left => "LEFT",
        }
    }
}

/// One inline comment submitted as part of a pull request review.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PrReviewComment {
    pub(crate) path: String,
    pub(crate) line: u64,
    #[serde(default)]
    pub(crate) start_line: Option<u64>,
    #[serde(default)]
    pub(crate) side: PrCommentSide,
    pub(crate) body: String,
}

/// Result of submitting a pull request review via [`submit_pr_review`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrReviewOutcome {
    pub(crate) inline_posted: usize,
    pub(crate) folded_into_body: usize,
}

/// Overall review verdict submitted to GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum PrReviewVerdict {
    Comment,
    Approve,
    RequestChanges,
}

impl PrReviewVerdict {
    fn api_event(self) -> &'static str {
        match self {
            Self::Comment => "COMMENT",
            Self::Approve => "APPROVE",
            Self::RequestChanges => "REQUEST_CHANGES",
        }
    }

    fn cli_flag(self) -> &'static str {
        match self {
            Self::Comment => "--comment",
            Self::Approve => "--approve",
            Self::RequestChanges => "--request-changes",
        }
    }
}

/// A GitHub issue to open with [`create_issue`].
#[derive(Debug)]
pub(crate) struct NewIssue<'a> {
    pub(crate) title: &'a str,
    pub(crate) body: &'a str,
    pub(crate) labels: &'a [String],
}

/// Opens `new` as a GitHub issue with `gh` at `program`, run in the checkout `dir` with
/// `search_path` as `PATH`, and returns the created [`GhIssue`].
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails (not signed in, unknown label, no GitHub remote) or prints
/// no issue URL.
pub(crate) fn create_issue(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    new: &NewIssue<'_>,
) -> Result<GhIssue> {
    let mut args: Vec<&str> = vec!["issue", "create", "--title", new.title, "--body-file", "-"];
    for label in new.labels {
        let trimmed = label.trim();
        if !trimmed.is_empty() {
            args.push("--label");
            args.push(trimmed);
        }
    }
    let printed = run(program, dir, search_path, &args, Some(new.body))?;
    let url = issue_url(&printed).ok_or_else(|| Error::GitHub {
        command: "gh issue create".to_owned(),
        message: format!("it printed no issue URL: {printed}"),
    })?;
    let number = issue_number_from_url(&url).ok_or_else(|| Error::GitHub {
        command: "gh issue create".to_owned(),
        message: format!("could not parse issue number from URL: {url}"),
    })?;

    // Hydrate full issue metadata (author, canonical labels, timestamps) when available, falling
    // back to the submitted fields if the follow-up view call fails.
    let view_args = [
        "issue",
        "view",
        url.as_str(),
        "--json",
        "number,title,body,url,labels,assignees,author,createdAt,updatedAt,comments",
    ];
    if let Ok(stdout) = run(program, dir, search_path, &view_args, None)
        && let Ok(raw) = serde_json::from_str::<Value>(&stdout)
        && let Some(issue) = parse_issue_value(&raw)
    {
        return Ok(issue);
    }

    Ok(GhIssue {
        number,
        title: new.title.to_owned(),
        body: new.body.to_owned(),
        url,
        labels: new
            .labels
            .iter()
            .map(|l| l.trim().to_owned())
            .filter(|l| !l.is_empty())
            .collect(),
        assignees: Vec::new(),
        author: String::new(),
        created_at: String::new(),
        updated_at: String::new(),
        comments_count: 0,
    })
}

/// The last line of `text` that is an issue's URL: `https://` and `/issues/`.
fn issue_url(text: &str) -> Option<String> {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with("https://") && line.contains("/issues/"))
        .map(str::to_owned)
}

/// Extracts the trailing numeric issue ID from a GitHub issue URL.
fn issue_number_from_url(url: &str) -> Option<u64> {
    let tail = url.rsplit("/issues/").next()?;
    let digits = tail.split(['?', '#', '/']).next()?;
    digits.parse().ok()
}

/// Result of a conditional `If-None-Match` check against `repos/{owner}/{repo}/events?per_page=1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EtagCheck {
    /// GitHub returned `304 Not Modified` (costs 0 API rate-limit points); skip full list calls.
    Unchanged,
    /// Repository events changed (or check could not confirm 304); carries the new `ETag` if present.
    Changed(Option<String>),
}

/// Checks whether a repository's GitHub events stream changed since `prev_etag` using a conditional
/// `If-None-Match` request (`gh api -i repos/{owner}/{repo}/events?per_page=1`).
/// Falls back to [`EtagCheck::Changed(None)`] on any network/CLI error so sync never stalls silently.
pub(crate) fn check_repo_events_etag(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    prev_etag: Option<&str>,
) -> EtagCheck {
    let header_value;
    let mut args = vec!["api", "-i", "repos/{owner}/{repo}/events?per_page=1"];
    if let Some(etag) = prev_etag.map(str::trim).filter(|e| !e.is_empty()) {
        header_value = format!("If-None-Match: {etag}");
        args.push("-H");
        args.push(&header_value);
    }
    match run(program, dir, search_path, &args, None) {
        Ok(stdout) => parse_events_etag_response(&stdout),
        Err(Error::GitHub { message, .. }) if message.contains("304") => EtagCheck::Unchanged,
        Err(_) => EtagCheck::Changed(None),
    }
}

fn parse_events_etag_response(raw: &str) -> EtagCheck {
    let mut lines = raw.lines();
    let Some(status_line) = lines.next() else {
        return EtagCheck::Changed(None);
    };
    if status_line.contains(" 304") {
        return EtagCheck::Unchanged;
    }
    let mut etag = None;
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':')
            && name.trim().eq_ignore_ascii_case("etag")
        {
            let cleaned = val.trim();
            if !cleaned.is_empty() {
                etag = Some(cleaned.to_owned());
            }
            break;
        }
    }
    EtagCheck::Changed(etag)
}

/// Lists up to 50 open issues for the repository in `dir` via `gh issue list`.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails or returns unreadable JSON.
pub(crate) fn list_issues(program: &Path, dir: &Path, search_path: &OsStr) -> Result<Vec<GhIssue>> {
    let args = [
        "issue",
        "list",
        "--state",
        "open",
        "--limit",
        "50",
        "--json",
        "number,title,body,url,labels,assignees,author,createdAt,updatedAt,comments",
    ];
    let stdout = run(program, dir, search_path, &args, None)?;
    parse_issues_json(&stdout).map_err(|message| Error::GitHub {
        command: "gh issue list".to_owned(),
        message,
    })
}

/// Lists up to 50 open pull requests for the repository in `dir` via `gh pr list`.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails or returns unreadable JSON.
pub(crate) fn list_prs(program: &Path, dir: &Path, search_path: &OsStr) -> Result<Vec<GhPr>> {
    let args = [
        "pr",
        "list",
        "--state",
        "open",
        "--limit",
        "50",
        "--json",
        "number,title,body,url,labels,assignees,author,headRefName,headRefOid,baseRefName,isDraft,mergeable,reviewDecision,statusCheckRollup,additions,deletions,changedFiles,createdAt,updatedAt",
    ];
    let stdout = run(program, dir, search_path, &args, None)?;
    parse_prs_json(&stdout).map_err(|message| Error::GitHub {
        command: "gh pr list".to_owned(),
        message,
    })
}

/// Reads the unified diff of pull request `number` via `gh pr diff`.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails.
pub(crate) fn pr_diff(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Result<String> {
    let num = number.to_string();
    let args = ["pr", "diff", &num];
    run(program, dir, search_path, &args, None)
}

fn validate_pr_target(target: &str) -> Result<&str> {
    let trimmed = target.trim();
    let valid_num = trimmed.parse::<u64>().is_ok_and(|n| n >= 1);
    let valid_url = trimmed.starts_with("https://") && trimmed.contains("/pull/");
    if trimmed.starts_with('-') || (!valid_num && !valid_url) {
        return Err(Error::BadRequest(format!(
            "invalid PR target {target:?}: expected a positive PR number or https://.../pull/<n> URL"
        )));
    }
    Ok(trimmed)
}

/// Marks draft pull request `url` ready for review (`gh pr ready`).
///
/// # Errors
///
/// [`Error::BadRequest`] when `url` is not a valid PR target, or [`Error::GitHub`] when `gh` fails.
pub(crate) fn pr_ready(program: &Path, dir: &Path, search_path: &OsStr, url: &str) -> Result<()> {
    let target = validate_pr_target(url)?;
    let args = ["pr", "ready", target];
    drop(run(program, dir, search_path, &args, None)?);
    Ok(())
}

/// Merges pull request `url` using `method`. Local/worktree cleanup is handled separately by
/// Postil so `gh` never fails trying to delete a branch currently checked out in a worktree.
///
/// # Errors
///
/// [`Error::BadRequest`] when `url` is not a valid PR target, or [`Error::GitHub`] when `gh` fails.
pub(crate) fn pr_merge(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    url: &str,
    method: MergeMethod,
) -> Result<()> {
    let target = validate_pr_target(url)?;
    let args = ["pr", "merge", target, method.cli_flag()];
    drop(run(program, dir, search_path, &args, None)?);
    Ok(())
}

/// Fetches the structured CI checks for PR `target` (positive PR number or `https://` URL).
///
/// # Errors
///
/// [`Error::BadRequest`] when `target` is invalid, or [`Error::GitHub`] when `gh` fails or
/// returns unreadable JSON.
pub(crate) fn pr_checks(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    target: &str,
) -> Result<Vec<GhCheck>> {
    let trimmed = validate_pr_target(target)?;
    let args = ["pr", "view", trimmed, "--json", "statusCheckRollup"];
    let stdout = run(program, dir, search_path, &args, None)?;
    let val: Value = serde_json::from_str(&stdout).map_err(|error| Error::GitHub {
        command: "gh pr view".to_owned(),
        message: format!("invalid JSON: {error}"),
    })?;
    Ok(parse_checks(val.get("statusCheckRollup")))
}

/// Returns the authenticated GitHub login for `gh` (`gh api user --jq .login`), if signed in.
pub(crate) fn current_user(program: &Path, dir: &Path, search_path: &OsStr) -> Option<String> {
    let stdout = run(
        program,
        dir,
        search_path,
        &["api", "user", "--jq", ".login"],
        None,
    )
    .ok()?;
    let login = stdout.trim();
    if login.is_empty() || login.contains(char::is_whitespace) {
        None
    } else {
        Some(login.to_owned())
    }
}

/// Fetches failed job logs for GitHub Actions workflow run `run_id`, truncated from the start
/// to keep the tail (where errors appear) within [`MAX_CHECK_LOG_BYTES`].
///
/// # Errors
///
/// [`Error::BadRequest`] when `run_id` is not numeric, or [`Error::GitHub`] when `gh` fails.
pub(crate) fn run_failed_log(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    run_id: &str,
) -> Result<String> {
    let trimmed = run_id.trim();
    if trimmed.is_empty() || !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Err(Error::BadRequest(format!("invalid run_id {run_id:?}")));
    }
    let args = ["run", "view", trimmed, "--log-failed"];
    let raw = run(program, dir, search_path, &args, None)?;
    if raw.len() <= MAX_CHECK_LOG_BYTES {
        return Ok(raw);
    }
    let start = raw.ceil_char_boundary(raw.len() - MAX_CHECK_LOG_BYTES);
    Ok(format!("... (log truncated) ...\n{}", &raw[start..]))
}

/// Fetches both inline review comments and conversation comments on PR `number`.
pub(crate) fn pr_comments(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Vec<GhPrComment> {
    std::thread::scope(|scope| {
        let inline =
            scope.spawn(move || fetch_inline_pr_comments(program, dir, search_path, number));
        let conversation = fetch_conversation_pr_comments(program, dir, search_path, number);
        let mut out = inline.join().unwrap_or_default();
        out.extend(conversation);
        out
    })
}

fn fetch_inline_pr_comments(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Vec<GhPrComment> {
    let Ok(slug) = repo_slug(program, dir, search_path) else {
        return Vec::new();
    };
    let endpoint = format!("repos/{slug}/pulls/{number}/comments?per_page=100");
    let Ok(stdout) = run(program, dir, search_path, &["api", &endpoint], None) else {
        return Vec::new();
    };
    let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&stdout) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| {
            let body = item.get("body")?.as_str()?.trim().to_owned();
            if body.is_empty() {
                return None;
            }
            Some(GhPrComment {
                id: item
                    .get("id")
                    .and_then(Value::as_u64)
                    .map_or_else(String::new, |n| format!("rc-{n}")),
                author: item
                    .get("user")
                    .and_then(|u| u.get("login"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                body,
                path: item.get("path").and_then(Value::as_str).map(str::to_owned),
                line: item
                    .get("line")
                    .and_then(Value::as_u64)
                    .or_else(|| item.get("original_line").and_then(Value::as_u64)),
                created_at: item
                    .get("created_at")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                url: item
                    .get("html_url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                is_review_comment: true,
            })
        })
        .collect()
}

fn fetch_conversation_pr_comments(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Vec<GhPrComment> {
    let num = number.to_string();
    let args = ["pr", "view", &num, "--json", "comments,reviews"];
    let Ok(stdout) = run(program, dir, search_path, &args, None) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&stdout) else {
        return Vec::new();
    };
    parse_conversation_pr_comments(&val)
}

fn parse_conversation_pr_comments(val: &Value) -> Vec<GhPrComment> {
    let mut out = Vec::new();
    if let Some(items) = val.get("comments").and_then(Value::as_array) {
        for (idx, item) in items.iter().enumerate() {
            let body = item
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if body.is_empty() {
                continue;
            }
            out.push(GhPrComment {
                id: item
                    .get("id")
                    .and_then(Value::as_str)
                    .map_or_else(|| format!("ic-{idx}"), str::to_owned),
                author: item
                    .get("author")
                    .and_then(|a| a.get("login"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                body,
                path: None,
                line: None,
                created_at: item
                    .get("createdAt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                url: item
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                is_review_comment: false,
            });
        }
    }
    if let Some(reviews) = val.get("reviews").and_then(Value::as_array) {
        for (idx, item) in reviews.iter().enumerate() {
            let body = item
                .get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if body.is_empty() {
                continue;
            }
            out.push(GhPrComment {
                id: item
                    .get("id")
                    .and_then(Value::as_str)
                    .map_or_else(|| format!("rv-{idx}"), str::to_owned),
                author: item
                    .get("author")
                    .and_then(|a| a.get("login"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                body,
                path: None,
                line: None,
                created_at: item
                    .get("submittedAt")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                url: String::new(),
                is_review_comment: false,
            });
        }
    }
    out
}

/// Fetches full pull request detail (metadata, unified diff, CI checks, and comments) for the
/// manual PR diff viewer.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails or returns unreadable JSON.
pub(crate) fn pr_detail(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Result<GhPrDetail> {
    let num = number.to_string();
    let (view_res, diff_res, mut comments) = std::thread::scope(|scope| {
        let diff_handle = scope.spawn(move || pr_diff(program, dir, search_path, number));
        let inline_handle =
            scope.spawn(move || fetch_inline_pr_comments(program, dir, search_path, number));
        let args = [
            "pr",
            "view",
            &num,
            "--json",
            "number,title,body,url,state,isDraft,baseRefName,headRefName,headRefOid,statusCheckRollup,comments,reviews",
        ];
        let view_res = run(program, dir, search_path, &args, None);
        let diff_res = diff_handle
            .join()
            .expect("pr_diff worker thread does not panic");
        let inline = inline_handle.join().unwrap_or_default();
        (view_res, diff_res, inline)
    });
    let stdout = view_res?;
    let val: Value = serde_json::from_str(&stdout).map_err(|error| Error::GitHub {
        command: "gh pr view".to_owned(),
        message: format!("invalid JSON: {error}"),
    })?;
    let str_field = |key: &str| {
        val.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let diff = diff_res?;
    comments.extend(parse_conversation_pr_comments(&val));
    let checks = parse_checks(val.get("statusCheckRollup"));
    Ok(GhPrDetail {
        number: val.get("number").and_then(Value::as_u64).unwrap_or(number),
        title: str_field("title"),
        body: str_field("body"),
        url: str_field("url"),
        state: str_field("state"),
        is_draft: val.get("isDraft").and_then(Value::as_bool).unwrap_or(false),
        base_ref: str_field("baseRefName"),
        head_ref: str_field("headRefName"),
        head_oid: str_field("headRefOid"),
        diff,
        checks,
        comments,
    })
}

/// Parameters for submitting a pull request review via [`submit_pr_review`].
#[derive(Debug)]
pub(crate) struct PrReviewSubmission<'a> {
    pub(crate) number: u64,
    pub(crate) verdict: PrReviewVerdict,
    pub(crate) body: &'a str,
    pub(crate) comments: &'a [PrReviewComment],
    /// Optional PR head commit OID pinned as `commit_id` on the review payload.
    pub(crate) commit_id: Option<&'a str>,
    /// Optional unified PR diff used to fold out-of-diff inline comments into the review body
    /// before hitting GitHub's API (preventing 422 rejections).
    pub(crate) diff: Option<&'a str>,
}

/// Submits a pull request review (with optional inline comments) to GitHub via `gh`.
///
/// Inline comments that fall outside the PR's diff hunks (or when GitHub rejects inline
/// placement with HTTP 422) are automatically folded into an `### Additional Findings` section
/// of the review body so the review is never lost.
///
/// # Errors
///
/// [`Error::BadRequest`] when a comment is malformed, or [`Error::GitHub`] when `gh` fails.
pub(crate) fn submit_pr_review(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    review: &PrReviewSubmission<'_>,
) -> Result<PrReviewOutcome> {
    for c in review.comments {
        if c.path.trim().is_empty() || c.line == 0 || c.body.trim().is_empty() {
            return Err(Error::BadRequest(format!(
                "invalid inline review comment on {:?}:{} (path, line >= 1, and body are required)",
                c.path, c.line
            )));
        }
    }

    let (inline, folded) = partition_comments(review.comments, review.diff);
    let combined_body = append_folded_comments(review.body, &folded);

    if inline.is_empty() {
        submit_body_only_review(program, dir, search_path, review, &combined_body)?;
        return Ok(PrReviewOutcome {
            inline_posted: 0,
            folded_into_body: folded.len(),
        });
    }

    let slug = repo_slug(program, dir, search_path)?;
    let input = build_review_payload(review, &inline, combined_body);
    let endpoint = format!("repos/{slug}/pulls/{}/reviews", review.number);
    let args = ["api", &endpoint, "--method", "POST", "--input", "-"];
    match run(program, dir, search_path, &args, Some(&input)) {
        Ok(_) => Ok(PrReviewOutcome {
            inline_posted: inline.len(),
            folded_into_body: folded.len(),
        }),
        Err(Error::GitHub { message, .. })
            if message.contains("422") || message.contains("Unprocessable") =>
        {
            // PR head moved or GitHub rejected an inline line; fall back to body-only so the
            // engineer's review is still posted intact.
            let all_refs: Vec<&PrReviewComment> = review.comments.iter().collect();
            let fallback = append_folded_comments(review.body, &all_refs);
            submit_body_only_review(program, dir, search_path, review, &fallback)?;
            Ok(PrReviewOutcome {
                inline_posted: 0,
                folded_into_body: review.comments.len(),
            })
        }
        Err(error) => Err(error),
    }
}

fn repo_slug(program: &Path, dir: &Path, search_path: &OsStr) -> Result<String> {
    let slug = run(
        program,
        dir,
        search_path,
        &[
            "repo",
            "view",
            "--json",
            "nameWithOwner",
            "--jq",
            ".nameWithOwner",
        ],
        None,
    )?;
    let slug = slug.trim();
    if slug.is_empty() || !slug.contains('/') {
        return Err(Error::GitHub {
            command: "gh repo view".to_owned(),
            message: format!("could not determine owner/repo slug: {slug:?}"),
        });
    }
    Ok(slug.to_owned())
}

fn build_review_payload(
    review: &PrReviewSubmission<'_>,
    inline: &[&PrReviewComment],
    body: String,
) -> String {
    let api_comments: Vec<Value> = inline
        .iter()
        .map(|c| {
            let side = c.side.as_api_str();
            let mut obj = serde_json::Map::new();
            obj.insert("path".to_owned(), Value::String(c.path.trim().to_owned()));
            obj.insert("line".to_owned(), Value::from(c.line));
            obj.insert("side".to_owned(), Value::String(side.to_owned()));
            obj.insert("body".to_owned(), Value::String(c.body.trim().to_owned()));
            if let Some(start) = c.start_line
                && start >= 1
                && start < c.line
            {
                obj.insert("start_line".to_owned(), Value::from(start));
                obj.insert("start_side".to_owned(), Value::String(side.to_owned()));
            }
            Value::Object(obj)
        })
        .collect();

    let mut payload = serde_json::Map::new();
    payload.insert(
        "event".to_owned(),
        Value::String(review.verdict.api_event().to_owned()),
    );
    payload.insert("body".to_owned(), Value::String(body));
    payload.insert("comments".to_owned(), Value::Array(api_comments));
    if let Some(oid) = review.commit_id.map(str::trim).filter(|s| !s.is_empty()) {
        payload.insert("commit_id".to_owned(), Value::String(oid.to_owned()));
    }
    Value::Object(payload).to_string()
}

fn submit_body_only_review(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    review: &PrReviewSubmission<'_>,
    body: &str,
) -> Result<()> {
    let num = review.number.to_string();
    let args = [
        "pr",
        "review",
        &num,
        review.verdict.cli_flag(),
        "--body-file",
        "-",
    ];
    let fallback_body = if body.trim().is_empty() {
        match review.verdict {
            PrReviewVerdict::Approve => "Approved via Postil.",
            PrReviewVerdict::RequestChanges => "Changes requested via Postil.",
            PrReviewVerdict::Comment => "Reviewed via Postil.",
        }
    } else {
        body
    };
    drop(run(program, dir, search_path, &args, Some(fallback_body))?);
    Ok(())
}

fn partition_comments<'a>(
    comments: &'a [PrReviewComment],
    diff: Option<&str>,
) -> (Vec<&'a PrReviewComment>, Vec<&'a PrReviewComment>) {
    let Some(diff) = diff else {
        return (comments.iter().collect(), Vec::new());
    };
    let index = diff_commentable_hunks(diff);
    let mut inline = Vec::new();
    let mut folded = Vec::new();
    for c in comments {
        let path = normalize_diff_path(c.path.trim());
        let valid_start = c.start_line.filter(|&s| s >= 1 && s < c.line);
        let in_hunk = index.get(&path).is_some_and(|hunks| {
            hunks.iter().any(|(left, right)| {
                let set = match c.side {
                    PrCommentSide::Right => right,
                    PrCommentSide::Left => left,
                };
                set.contains(&c.line) && valid_start.is_none_or(|start| set.contains(&start))
            })
        });
        if in_hunk {
            inline.push(c);
        } else {
            folded.push(c);
        }
    }
    (inline, folded)
}

fn append_folded_comments(body: &str, folded: &[&PrReviewComment]) -> String {
    if folded.is_empty() {
        return body.to_owned();
    }
    let mut section = String::from("### Additional Findings\n");
    for c in folded {
        let loc = match c.start_line {
            Some(start) if start >= 1 && start < c.line => {
                format!("{}:{start}-{}", c.path.trim(), c.line)
            }
            _ => format!("{}:{}", c.path.trim(), c.line),
        };
        section.push_str(&format!("- **`{loc}`**: {}\n", c.body.trim()));
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        section
    } else {
        format!("{trimmed}\n\n{section}")
    }
}

fn normalize_diff_path(path: &str) -> String {
    let stripped = path
        .strip_prefix("a/")
        .or_else(|| path.strip_prefix("b/"))
        .unwrap_or(path);
    stripped.trim_start_matches("./").to_owned()
}

type HunkLines = (HashSet<u64>, HashSet<u64>);

/// Parses unified diff hunks into a map of `path -> Vec<(left_lines, right_lines)>` per hunk.
/// Tracking remaining hunk counts ensures deleted lines starting with `-- ` (rendered as `--- `)
/// or added lines starting with `++ ` (`+++ `) inside a hunk are never mistaken for file headers.
fn diff_commentable_hunks(diff: &str) -> HashMap<String, Vec<HunkLines>> {
    let mut map: HashMap<String, Vec<HunkLines>> = HashMap::new();
    let mut current_path: Option<String> = None;
    let mut left_line: u64 = 0;
    let mut right_line: u64 = 0;
    let mut left_rem: u64 = 0;
    let mut right_rem: u64 = 0;

    for line in diff.lines() {
        let in_hunk = left_rem > 0 || right_rem > 0;
        if in_hunk {
            if let Some(path) = &current_path
                && let Some(hunk) = map.get_mut(path).and_then(|v| v.last_mut())
            {
                if line.starts_with('+') {
                    hunk.1.insert(right_line);
                    right_line += 1;
                    right_rem = right_rem.saturating_sub(1);
                } else if line.starts_with('-') {
                    hunk.0.insert(left_line);
                    left_line += 1;
                    left_rem = left_rem.saturating_sub(1);
                } else if line.starts_with(' ') {
                    hunk.0.insert(left_line);
                    hunk.1.insert(right_line);
                    left_line += 1;
                    right_line += 1;
                    left_rem = left_rem.saturating_sub(1);
                    right_rem = right_rem.saturating_sub(1);
                } else if line.starts_with('\\') {
                    // "\ No newline at end of file" does not advance either counter.
                } else {
                    left_rem = 0;
                    right_rem = 0;
                }
            }
            continue;
        }

        if line.starts_with("diff --git ") {
            current_path = None;
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            let raw = rest.trim();
            current_path = if raw == "/dev/null" {
                current_path.take()
            } else {
                Some(normalize_diff_path(raw.trim_matches('"')))
            };
        } else if let Some(rest) = line.strip_prefix("--- ") {
            let raw = rest.trim();
            if raw != "/dev/null" {
                current_path = Some(normalize_diff_path(raw.trim_matches('"')));
            }
        } else if let Some((l_start, l_count, r_start, r_count)) = parse_hunk_header(line)
            && let Some(path) = &current_path
        {
            left_line = l_start;
            right_line = r_start;
            left_rem = l_count;
            right_rem = r_count;
            map.entry(path.clone())
                .or_default()
                .push(Default::default());
        }
    }
    map
}

fn parse_hunk_header(line: &str) -> Option<(u64, u64, u64, u64)> {
    let rest = line.strip_prefix("@@ -")?;
    let (left_part, after_left) = rest.split_once(" +")?;
    let (right_part, _) = after_left.split_once(" @@")?;
    let parse_pair = |part: &str| -> Option<(u64, u64)> {
        if let Some((start, count)) = part.split_once(',') {
            Some((start.parse().ok()?, count.parse().ok()?))
        } else {
            Some((part.parse().ok()?, 1))
        }
    };
    let (l_start, l_count) = parse_pair(left_part)?;
    let (r_start, r_count) = parse_pair(right_part)?;
    Some((l_start, l_count, r_start, r_count))
}

fn parse_issue_value(item: &Value) -> Option<GhIssue> {
    let number = item.get("number").and_then(Value::as_u64)?;
    let title = item
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let body = item
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let url = item
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let labels = item
        .get("labels")
        .and_then(Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .filter_map(|l| l.get("name").and_then(Value::as_str).map(str::to_owned))
                .collect()
        });
    let assignees = item
        .get("assignees")
        .and_then(Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .filter_map(|a| a.get("login").and_then(Value::as_str).map(str::to_owned))
                .collect()
        });
    let author = item
        .get("author")
        .and_then(|a| a.get("login"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let created_at = item
        .get("createdAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let updated_at = item
        .get("updatedAt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let comments_count = item
        .get("comments")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    Some(GhIssue {
        number,
        title,
        body,
        url,
        labels,
        assignees,
        author,
        created_at,
        updated_at,
        comments_count,
    })
}

fn parse_issues_json(stdout: &str) -> std::result::Result<Vec<GhIssue>, String> {
    let raw: Vec<Value> = serde_json::from_str(stdout).map_err(|e| format!("invalid JSON: {e}"))?;
    Ok(raw.iter().filter_map(parse_issue_value).collect())
}

fn parse_prs_json(stdout: &str) -> std::result::Result<Vec<GhPr>, String> {
    let raw: Vec<Value> = serde_json::from_str(stdout).map_err(|e| format!("invalid JSON: {e}"))?;
    let mut out = Vec::with_capacity(raw.len());
    for item in raw {
        let Some(number) = item.get("number").and_then(Value::as_u64) else {
            continue;
        };
        let str_field = |key: &str| {
            item.get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let labels = item
            .get("labels")
            .and_then(Value::as_array)
            .map_or_default(|arr| {
                arr.iter()
                    .filter_map(|l| l.get("name").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            });
        let assignees = item
            .get("assignees")
            .and_then(Value::as_array)
            .map_or_default(|arr| {
                arr.iter()
                    .filter_map(|a| a.get("login").and_then(Value::as_str).map(str::to_owned))
                    .collect()
            });
        let author = item
            .get("author")
            .and_then(|a| a.get("login"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let checks_state = summarize_checks(item.get("statusCheckRollup"));
        let checks = parse_checks(item.get("statusCheckRollup"));
        out.push(GhPr {
            number,
            title: str_field("title"),
            body: str_field("body"),
            url: str_field("url"),
            labels,
            assignees,
            author,
            head_ref: str_field("headRefName"),
            head_oid: str_field("headRefOid"),
            base_ref: str_field("baseRefName"),
            is_draft: item
                .get("isDraft")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            mergeable: str_field("mergeable"),
            review_decision: str_field("reviewDecision"),
            checks_state,
            checks,
            additions: item.get("additions").and_then(Value::as_u64).unwrap_or(0),
            deletions: item.get("deletions").and_then(Value::as_u64).unwrap_or(0),
            changed_files: item
                .get("changedFiles")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            created_at: str_field("createdAt"),
            updated_at: str_field("updatedAt"),
        });
    }
    Ok(out)
}

fn parse_checks(rollup: Option<&Value>) -> Vec<GhCheck> {
    let Some(items) = rollup.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for entry in items {
        let get_str = |key: &str| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned()
        };
        let name = {
            let n = get_str("name");
            if n.is_empty() { get_str("context") } else { n }
        };
        if name.is_empty() {
            continue;
        }
        let status = {
            let s = get_str("status");
            if s.is_empty() { get_str("state") } else { s }
        };
        let conclusion = get_str("conclusion");
        let details_url = {
            let u = get_str("detailsUrl");
            if u.is_empty() {
                get_str("targetUrl")
            } else {
                u
            }
        };
        let workflow_name = get_str("workflowName");
        out.push(GhCheck {
            name,
            status,
            conclusion,
            details_url,
            workflow_name,
        });
    }
    out
}

fn summarize_checks(rollup: Option<&Value>) -> String {
    let Some(items) = rollup.and_then(Value::as_array) else {
        return String::new();
    };
    if items.is_empty() {
        return String::new();
    }
    let mut saw_pending = false;
    let mut saw_pass = false;
    for entry in items {
        let non_empty = |key: &str| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        };
        let state = non_empty("conclusion")
            .or_else(|| non_empty("state"))
            .or_else(|| non_empty("status"))
            .unwrap_or("");
        match state {
            "FAILURE" | "ERROR" | "TIMED_OUT" | "CANCELLED" | "ACTION_REQUIRED"
            | "STARTUP_FAILURE" => {
                return "failing".to_owned();
            }
            "PENDING" | "IN_PROGRESS" | "QUEUED" | "EXPECTED" => saw_pending = true,
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => saw_pass = true,
            _ => {}
        }
    }
    if saw_pending {
        "pending".to_owned()
    } else if saw_pass {
        "passing".to_owned()
    } else {
        String::new()
    }
}

/// Runs `gh` with `args` in `dir`, writing `input` to its standard input, bounded to `GH_TIMEOUT`,
/// and returns what it printed.
fn run(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    args: &[&str],
    input: Option<&str>,
) -> Result<String> {
    let command_line = format!("gh {}", args[..args.len().min(2)].join(" "));
    let failed = |message: String| Error::GitHub {
        command: command_line.clone(),
        message,
    };
    let mut child = Command::new(program)
        .args(args)
        .current_dir(dir)
        .process_group(0)
        // Credential helpers and `git`, which gh runs, are found by the login shell's PATH.
        .env("PATH", search_path)
        // Never a question on a terminal there is none of: gh fails and says why instead.
        .env("GH_PROMPT_DISABLED", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("NO_COLOR", "1")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| failed(error.to_string()))?;

    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        let bytes = text.as_bytes().to_vec();
        drop(
            std::thread::Builder::new()
                .name("gh-stdin".to_owned())
                .spawn(move || drop(stdin.write_all(&bytes))),
        );
    }

    let deadline = Instant::now() + GH_TIMEOUT;
    let stdout_rx = read_pipe(child.stdout.take());
    let stderr_rx = read_pipe(child.stderr.take());
    let stdout = recv_before(&stdout_rx, deadline);
    let stderr = stdout
        .as_ref()
        .and_then(|_| recv_before(&stderr_rx, deadline));
    let (Some(stdout), Some(stderr)) = (stdout, stderr) else {
        agents::kill_group(child.id());
        drop(child.kill());
        drop(child.wait());
        return Err(failed(format!(
            "timed out after {} s",
            GH_TIMEOUT.as_secs()
        )));
    };
    let status = child.wait().map_err(|error| failed(error.to_string()))?;
    if !status.success() {
        let err = stderr.trim();
        let out = stdout.trim();
        let combined = match (err.is_empty(), out.is_empty()) {
            (false, false) => format!("{err} ({out})"),
            (false, true) => err.to_owned(),
            (true, false) => out.to_owned(),
            (true, true) => format!("exited with status {status}"),
        };
        return Err(failed(combined));
    }
    Ok(stdout)
}

fn read_pipe(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::sync_channel(1);
    if let Some(mut pipe) = pipe {
        drop(
            std::thread::Builder::new()
                .name("gh-output".to_owned())
                .spawn(move || {
                    let mut bytes = Vec::new();
                    drop((&mut pipe).take(MAX_GH_OUTPUT).read_to_end(&mut bytes));
                    drop(io::copy(&mut pipe, &mut io::sink()));
                    drop(tx.send(String::from_utf8_lossy(&bytes).into_owned()));
                }),
        );
    }
    rx
}

fn recv_before(rx: &mpsc::Receiver<String>, deadline: Instant) -> Option<String> {
    let left = deadline.saturating_duration_since(Instant::now());
    rx.recv_timeout(left).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summarize_checks_handles_null_conclusion_and_startup_failure() {
        let running = serde_json::json!([
            { "conclusion": "SUCCESS", "status": "COMPLETED" },
            { "conclusion": null, "status": "IN_PROGRESS" }
        ]);
        assert_eq!(summarize_checks(Some(&running)), "pending");

        let empty_conclusion = serde_json::json!([
            { "conclusion": "", "status": "QUEUED" }
        ]);
        assert_eq!(summarize_checks(Some(&empty_conclusion)), "pending");

        let startup_fail = serde_json::json!([
            { "conclusion": "STARTUP_FAILURE", "status": "COMPLETED" }
        ]);
        assert_eq!(summarize_checks(Some(&startup_fail)), "failing");
    }

    #[test]
    fn issue_url_and_number_parsing() {
        let output = "Creating issue in org/repo\n\nhttps://github.com/org/repo/issues/42\n";
        let url = issue_url(output).expect("extracts issue URL");
        assert_eq!(url, "https://github.com/org/repo/issues/42");
        assert_eq!(issue_number_from_url(&url), Some(42));
        assert_eq!(
            issue_number_from_url("https://github.com/org/repo/issues/107?ref=hub#top"),
            Some(107)
        );
        assert_eq!(issue_url("no url here"), None);
    }

    #[test]
    fn partition_comments_keeps_in_hunk_lines_and_folds_out_of_diff_comments() {
        let diff = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -10,5 +10,5 @@ fn demo() {
 let a = 1;
--- old sql comment
-let b = 2;
+let b = 3;
+let c = 4;
 let d = 5;
";
        let comments = vec![
            PrReviewComment {
                path: "src/lib.rs".to_owned(),
                line: 12,
                start_line: Some(11),
                side: PrCommentSide::Right,
                body: "Good range".to_owned(),
            },
            PrReviewComment {
                path: "src/lib.rs".to_owned(),
                line: 12,
                start_line: None,
                side: PrCommentSide::Left,
                body: "Deleted line after -- comment".to_owned(),
            },
            PrReviewComment {
                path: "src/lib.rs".to_owned(),
                line: 99,
                start_line: None,
                side: PrCommentSide::Right,
                body: "Outside hunk".to_owned(),
            },
        ];
        let (inline, folded) = partition_comments(&comments, Some(diff));
        assert_eq!(inline.len(), 2);
        assert_eq!(folded.len(), 1);
        assert_eq!(folded[0].line, 99);

        let body = append_folded_comments("Overall LGTM", &folded);
        assert!(body.contains("Overall LGTM"));
        assert!(body.contains("### Additional Findings"));
        assert!(body.contains("`src/lib.rs:99`"));
    }

    #[test]
    fn parse_checks_and_extract_actions_run_id() {
        let rollup = serde_json::json!([
            {
                "name": "clippy",
                "workflowName": "CI",
                "status": "COMPLETED",
                "conclusion": "FAILURE",
                "detailsUrl": "https://github.com/org/repo/actions/runs/987654321/job/123"
            },
            {
                "context": "deploy/preview",
                "state": "SUCCESS",
                "targetUrl": "https://preview.example.com"
            }
        ]);
        let checks = parse_checks(Some(&rollup));
        assert_eq!(checks.len(), 2);
        assert!(checks[0].is_failing());
        assert_eq!(
            extract_actions_run_id(&checks[0].details_url).as_deref(),
            Some("987654321")
        );
        assert!(!checks[1].is_failing());
        assert_eq!(extract_actions_run_id(&checks[1].details_url), None);
    }

    #[test]
    fn parse_events_etag_handles_304_and_200_headers() {
        assert_eq!(
            parse_events_etag_response(
                "HTTP/2.0 304 Not Modified\r\nX-RateLimit-Remaining: 5000\r\n\r\n"
            ),
            EtagCheck::Unchanged
        );
        assert_eq!(
            parse_events_etag_response(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: W/\"abc123\"\r\n\r\n[]"
            ),
            EtagCheck::Changed(Some("W/\"abc123\"".to_owned()))
        );
        assert_eq!(parse_events_etag_response(""), EtagCheck::Changed(None));
    }
}
