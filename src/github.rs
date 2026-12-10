//! Pull requests on GitHub, through GitHub's `gh` command (docs/design.md, "Ending a thread").
//! `gh` keeps the engineer's sign-in, finds the repository from the checkout's remotes, and
//! knows GitHub Enterprise hosts; Postil holds no token of its own.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc};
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
    last_url_line(text, "/pull/")
}

/// The last line of `text` that is a web address (`https://`) with `part` in it.
fn last_url_line(text: &str, part: &str) -> Option<String> {
    text.lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with("https://") && line.contains(part))
        .map(str::to_owned)
}

/// The state and draft flag of the pull request at `url`, read with `gh` as [`create`] runs it.
///
/// # Errors
///
/// [`Error::BadRequest`] when `url` is not one of this repository's pull requests (the
/// record is a file a hand edit can change); [`Error::GitHub`] with `gh`'s message, or for a
/// state it does not know.
pub(crate) fn state(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    url: &str,
) -> Result<(PullState, Option<bool>)> {
    let target = pr_target_here(program, dir, search_path, url)?;
    let args = ["pr", "view", &target, "--json", "state,isDraft"];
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
        CheckOutcome::of(state) == CheckOutcome::Failed
    }
}

/// What a check's conclusion (or a commit status's state) says about the pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckOutcome {
    Failed,
    Pending,
    Passed,
    /// Says nothing either way: a run cancelled (most often for a newer push), one waiting
    /// for a maintainer to approve it (`ACTION_REQUIRED`), or a state GitHub adds.
    Neither,
}

impl CheckOutcome {
    fn of(state: &str) -> Self {
        match state {
            "FAILURE" | "ERROR" | "TIMED_OUT" | "STARTUP_FAILURE" => Self::Failed,
            "PENDING" | "IN_PROGRESS" | "QUEUED" | "EXPECTED" => Self::Pending,
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => Self::Passed,
            _ => Self::Neither,
        }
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
    /// Whether `line` is where the comment was made in an older version of the file: GitHub
    /// gives no line in the current diff for code that has changed since.
    #[serde(default)]
    pub(crate) outdated: bool,
    /// Whether `line` is in the file as it was before the pull request (GitHub's left side):
    /// a comment on a line it removes, which the current file does not hold where it says.
    #[serde(default)]
    pub(crate) before: bool,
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
    /// Why the inline review comments could not be read, when they could not: the diff is still
    /// shown, and `comments` then holds only the conversation's, not a list read as complete.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) comments_error: Option<String>,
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
    /// The commit whose diff the comment was written on, as the page saves a draft: one
    /// written on another commit than the review's is posted in its body, where `line` cannot
    /// point at other code. Never sent to GitHub ([`build_review_payload`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) commit: Option<String>,
}

/// Result of submitting a pull request review via [`submit_pr_review`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PrReviewOutcome {
    pub(crate) inline_posted: usize,
    pub(crate) folded_into_body: usize,
    /// The comments, by their index in what was submitted, folded into the body but left out
    /// of it, as it would have passed GitHub's limit: posted nowhere, so a draft among them
    /// is kept.
    pub(crate) left_out: Vec<usize>,
    /// Why the review, posted, could not be recorded as sent by the pipeline that made it:
    /// sent again, it would be posted twice. Told with the rest of the outcome, so the drafts
    /// left out of it are still kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) not_recorded: Option<String>,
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

    /// The `state` GitHub gives a review posted with this verdict.
    fn posted_state(self) -> &'static str {
        match self {
            Self::Comment => "COMMENTED",
            Self::Approve => "APPROVED",
            Self::RequestChanges => "CHANGES_REQUESTED",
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

/// `value` as one field of a line of CSV, which is how gh reads each `--label`: a label with a
/// comma in it would otherwise be two, and one with a quote would fail to parse.
fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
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
    let named = || {
        new.labels
            .iter()
            .map(|label| label.trim())
            .filter(|label| !label.is_empty())
    };
    let labels: Vec<String> = named().map(csv_field).collect();
    let mut args: Vec<&str> = vec!["issue", "create", "--title", new.title, "--body-file", "-"];
    for label in &labels {
        args.push("--label");
        args.push(label);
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
    let view_args = ["issue", "view", url.as_str(), "--json", ISSUE_FIELDS];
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
        labels: named().map(str::to_owned).collect(),
        assignees: Vec::new(),
        author: String::new(),
        created_at: String::new(),
        updated_at: String::new(),
    })
}

/// The last line of `text` that is an issue's URL: `https://` and `/issues/`.
fn issue_url(text: &str) -> Option<String> {
    last_url_line(text, "/issues/")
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
    /// Repository events changed (or check could not confirm 304); carries the new `ETag` if
    /// present.
    Changed(Option<String>),
}

/// Checks whether a repository's GitHub events stream changed since `prev_etag` using a conditional
/// `If-None-Match` request (`gh api -i repos/{owner}/{repo}/events?per_page=1`) to `host`. Falls
/// back to [`EtagCheck::Changed(None)`] on any network/CLI error so sync never stalls silently.
pub(crate) fn check_repo_events_etag(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    host: &str,
    prev_etag: Option<&str>,
) -> EtagCheck {
    let header_value;
    let mut args = vec![
        "api",
        "-i",
        "repos/{owner}/{repo}/events?per_page=1",
        "--hostname",
        host,
    ];
    if let Some(etag) = prev_etag.map(str::trim).filter(|e| !e.is_empty()) {
        header_value = format!("If-None-Match: {etag}");
        args.push("-H");
        args.push(&header_value);
    }
    match run(program, dir, search_path, &args, None) {
        Ok(stdout) => parse_events_etag_response(&stdout),
        // `gh api` exits non-zero for any status above 299, 304 included.
        Err(Error::GitHub { message, .. }) if says_not_modified(&message) => EtagCheck::Unchanged,
        Err(_) => EtagCheck::Changed(None),
    }
}

/// Whether `gh`'s failure text reports HTTP status 304: its own `gh: HTTP 304` line, or the
/// response's status line (`HTTP/2.0 304 Not Modified`) that `-i` printed. Only the status
/// counts: a 304 anywhere else (an id, a time) is some other failure.
fn says_not_modified(message: &str) -> bool {
    message.contains("HTTP 304")
        || message
            .split(['\n', '('])
            .any(|line| is_not_modified_status(line.trim()))
}

/// Whether `line` is an HTTP status line with status 304 (`HTTP/1.1 304 Not Modified`).
fn is_not_modified_status(line: &str) -> bool {
    let mut words = line.split_whitespace();
    words.next().is_some_and(|proto| proto.starts_with("HTTP/")) && words.next() == Some("304")
}

fn parse_events_etag_response(raw: &str) -> EtagCheck {
    let mut lines = raw.lines();
    let Some(status_line) = lines.next() else {
        return EtagCheck::Changed(None);
    };
    if is_not_modified_status(status_line.trim()) {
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

/// How many open issues, and how many open pull requests, a sync keeps track of: the newest,
/// as `gh` lists them newest first. A repository with more has its oldest left out, which the
/// Hub's events take into account ([`crate::hub::events::diff_items`]). One more is asked for,
/// so a list longer than this is known to be cut, and one of exactly this many to be whole.
pub(crate) const LIST_LIMIT: usize = 100;

/// The fields of an issue `gh` is asked for, as [`parse_issue_value`] reads them.
const ISSUE_FIELDS: &str = "number,title,body,url,labels,assignees,author,createdAt,updatedAt";

/// Lists up to [`LIST_LIMIT`] open issues for the repository in `dir` via `gh issue list`.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails or returns unreadable JSON.
pub(crate) fn list_issues(program: &Path, dir: &Path, search_path: &OsStr) -> Result<Vec<GhIssue>> {
    let limit = (LIST_LIMIT + 1).to_string();
    let args = [
        "issue",
        "list",
        "--state",
        "open",
        "--limit",
        &limit,
        "--json",
        ISSUE_FIELDS,
    ];
    let stdout = run(program, dir, search_path, &args, None)?;
    parse_issues_json(&stdout).map_err(|message| Error::GitHub {
        command: "gh issue list".to_owned(),
        message,
    })
}

/// Lists up to [`LIST_LIMIT`] open pull requests for the repository in `dir` via `gh pr list`.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails or returns unreadable JSON.
pub(crate) fn list_prs(program: &Path, dir: &Path, search_path: &OsStr) -> Result<Vec<GhPr>> {
    let limit = (LIST_LIMIT + 1).to_string();
    let args = [
        "pr",
        "list",
        "--state",
        "open",
        "--limit",
        &limit,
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

/// Where a pull request's head is, as `gh` finds it ([`pr_head`]).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PrHead {
    /// The commit it is at; `None` when GitHub gives none.
    pub(crate) oid: Option<String>,
    /// Its branch's name, in the repository it comes from; `None` when GitHub gives none.
    pub(crate) branch: Option<String>,
    /// Its target base branch name (e.g. `main`); `None` when GitHub gives none.
    pub(crate) base_branch: Option<String>,
    /// True when it comes from another repository (a fork): its branch is not one of this
    /// repository's, so pushing a branch of that name here would not update it.
    pub(crate) from_fork: bool,
}

/// Where pull request `number`'s head is now, as `gh` finds it: in the repository `gh` works
/// on in `dir`, the one [`pr_diff`] reads.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails or its answer cannot be read.
pub(crate) fn pr_head(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Result<PrHead> {
    let num = number.to_string();
    let args = [
        "pr",
        "view",
        &num,
        "--json",
        "headRefOid,headRefName,baseRefName,isCrossRepository",
    ];
    let out = run(program, dir, search_path, &args, None)?;
    let val: Value = serde_json::from_str(&out).map_err(|error| Error::GitHub {
        command: "gh pr view".to_owned(),
        message: format!("its answer could not be read: {error}"),
    })?;
    let text = |key| {
        val.get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    Ok(PrHead {
        oid: text("headRefOid"),
        branch: text("headRefName"),
        base_branch: text("baseRefName"),
        from_fork: val
            .get("isCrossRepository")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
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

/// `target` as a pull request number of the repository `gh` works on in `dir`. A URL is
/// taken only when it names that repository: `gh` follows a URL to whatever repository it
/// names, and a request for one project must not merge another's pull request.
fn pr_target_here(program: &Path, dir: &Path, search_path: &OsStr, target: &str) -> Result<String> {
    let trimmed = validate_pr_target(target)?;
    if trimmed.parse::<u64>().is_ok() {
        return Ok(trimmed.to_owned());
    }
    let named = url_host(trimmed).and_then(|host| {
        let mut parts = trimmed.split('/').skip(3);
        let (owner, name, pull, number) =
            (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        let number = number.split(['?', '#']).next()?.parse::<u64>().ok()?;
        (pull == "pull" && number >= 1).then(|| (host, format!("{owner}/{name}"), number))
    });
    let Some((host, slug, number)) = named else {
        return Err(Error::BadRequest(format!(
            "invalid PR target {target:?}: expected https://<host>/<owner>/<repo>/pull/<n>"
        )));
    };
    let here = resolve_repo(program, dir, search_path)?;
    let same = |slug: &str| here.slug.eq_ignore_ascii_case(slug);
    let ours = here.host.eq_ignore_ascii_case(host)
        && (same(&slug)
            || renamed_to(program, dir, search_path, host, &slug).is_some_and(|now| same(&now)));
    if !ours {
        return Err(Error::BadRequest(format!(
            "PR {trimmed} is not one of this repository's ({}/{})",
            here.host, here.slug
        )));
    }
    Ok(number.to_string())
}

/// What repository `slug` on `host` is called now (`owner/name`), when GitHub answers for it:
/// a pull request's address keeps the name its repository had when it was opened, and GitHub
/// follows a renamed or transferred repository's old name to its new one.
fn renamed_to(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    host: &str,
    slug: &str,
) -> Option<String> {
    let plain = slug.split('/').all(|part| {
        !part.is_empty()
            && !part.starts_with(['-', '.'])
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    });
    if !plain || slug.matches('/').count() != 1 {
        return None;
    }
    let path = format!("repos/{slug}");
    let args = ["api", &path, "--hostname", host, "--jq", ".html_url"];
    let url = run(program, dir, search_path, &args, None).ok()?;
    let url = url.trim();
    let now = url_host(url).filter(|now| now.eq_ignore_ascii_case(host))?;
    let rest = &url[url.find(now)? + now.len()..];
    let mut parts = rest.trim_start_matches('/').split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    (!owner.is_empty() && !name.is_empty() && parts.next().is_none())
        .then(|| format!("{owner}/{name}"))
}

/// Marks draft pull request `url` ready for review (`gh pr ready`).
///
/// # Errors
///
/// [`Error::BadRequest`] when `url` is not a valid PR target, or [`Error::GitHub`] when `gh` fails.
pub(crate) fn pr_ready(program: &Path, dir: &Path, search_path: &OsStr, url: &str) -> Result<()> {
    let target = pr_target_here(program, dir, search_path, url)?;
    let args = ["pr", "ready", &target];
    drop(run(program, dir, search_path, &args, None)?);
    Ok(())
}

/// A merge [`pr_merge`] makes: of pull request `url`, by `method`, and only while its head is
/// still `head`, when one is given.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PrMerge<'a> {
    pub(crate) url: &'a str,
    pub(crate) method: MergeMethod,
    pub(crate) head: Option<&'a str>,
}

/// Merges pull request `url` using `method`, when its head is still `head` if one is given:
/// commits someone pushed since are not merged unseen (`gh` refuses, and says the head
/// moved). Local/worktree cleanup is handled separately by Postil so `gh` never fails trying
/// to delete a branch currently checked out in a worktree.
///
/// # Errors
///
/// [`Error::BadRequest`] when `url` is not a valid PR target, or [`Error::GitHub`] when `gh` fails.
pub(crate) fn pr_merge(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    merge: &PrMerge<'_>,
) -> Result<()> {
    let PrMerge { url, method, head } = *merge;
    let target = pr_target_here(program, dir, search_path, url)?;
    let mut args = vec!["pr", "merge", &target, method.cli_flag()];
    if let Some(head) = head.map(str::trim).filter(|head| !head.is_empty()) {
        args.extend(["--match-head-commit", head]);
    }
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
    let target = pr_target_here(program, dir, search_path, target)?;
    let args = ["pr", "view", &target, "--json", "statusCheckRollup"];
    let val = pr_view_json(&run(program, dir, search_path, &args, None)?)?;
    Ok(parse_checks(val.get("statusCheckRollup")))
}

/// Returns the GitHub login `gh` is signed in as on `host` (`gh api user --hostname <host> --jq
/// .login`), if it is.
pub(crate) fn current_user(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    host: &str,
) -> Option<String> {
    let stdout = run(
        program,
        dir,
        search_path,
        &["api", "user", "--hostname", host, "--jq", ".login"],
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
    // Only its end is kept, so a log past what `gh` output may hold still gives that end.
    let raw = run_keeping(program, dir, search_path, &args, None, Keep::Tail)?;
    if raw.len() <= MAX_CHECK_LOG_BYTES {
        return Ok(raw);
    }
    let start = raw.ceil_char_boundary(raw.len() - MAX_CHECK_LOG_BYTES);
    Ok(format!("... (log truncated) ...\n{}", &raw[start..]))
}

/// Fetches both inline review comments and conversation comments on PR `number`.
///
/// # Errors
///
/// [`Error::GitHub`] when either cannot be read: a list missing some would read as all.
pub(crate) fn pr_comments(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Result<Vec<GhPrComment>> {
    std::thread::scope(|scope| {
        let inline =
            scope.spawn(move || fetch_inline_pr_comments(program, dir, search_path, number));
        let conversation = fetch_conversation_pr_comments(program, dir, search_path, number);
        let mut out = inline
            .join()
            .expect("the inline comments thread does not panic")?;
        out.extend(conversation?);
        Ok(out)
    })
}

fn fetch_inline_pr_comments(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Result<Vec<GhPrComment>> {
    let repo = resolve_repo(program, dir, search_path)?;
    let endpoint = format!("repos/{}/pulls/{number}/comments?per_page=100", repo.slug);
    let args = ["api", "--paginate", &endpoint, "--hostname", &repo.host];
    let stdout = run(program, dir, search_path, &args, None)?;
    let pages = json_pages(&stdout).ok_or_else(|| Error::GitHub {
        command: "gh api".to_owned(),
        message: format!("the inline comments of #{number} did not read as lists"),
    })?;
    Ok(pages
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
                author: login(&item, "user"),
                body,
                path: item.get("path").and_then(Value::as_str).map(str::to_owned),
                line: item
                    .get("line")
                    .and_then(Value::as_u64)
                    .or_else(|| item.get("original_line").and_then(Value::as_u64)),
                outdated: item.get("line").and_then(Value::as_u64).is_none()
                    && item.get("original_line").and_then(Value::as_u64).is_some(),
                before: item.get("side").and_then(Value::as_str) == Some("LEFT"),
                created_at: text(&item, "created_at"),
                url: text(&item, "html_url"),
                is_review_comment: true,
            })
        })
        .collect())
}

/// The items of every page `gh api --paginate` printed: one JSON array per page, back to back
/// (`[...][...]`), which is not one JSON value. `None` when a page is not an array (an error
/// GitHub sent in its place) or does not read: the items before it are not the whole list,
/// and would read as if they were.
fn json_pages(printed: &str) -> Option<Vec<Value>> {
    let mut items = Vec::new();
    for page in serde_json::Deserializer::from_str(printed).into_iter::<Value>() {
        match page {
            Ok(Value::Array(page)) => items.extend(page),
            _ => return None,
        }
    }
    Some(items)
}

fn fetch_conversation_pr_comments(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Result<Vec<GhPrComment>> {
    let num = number.to_string();
    let args = ["pr", "view", &num, "--json", "comments,reviews"];
    let val = pr_view_json(&run(program, dir, search_path, &args, None)?)?;
    Ok(parse_conversation_pr_comments(&val))
}

fn parse_conversation_pr_comments(val: &Value) -> Vec<GhPrComment> {
    let mut out = conversation_comments(val.get("comments"), "ic", "createdAt", Some("url"));
    out.extend(conversation_comments(
        val.get("reviews"),
        "rv",
        "submittedAt",
        None,
    ));
    out
}

/// The comments (or reviews) of `items`, as `gh pr view` lists them, that say something: one
/// without an id is given `<prefix>-<index>`, its time is read from `date_key`, and its address
/// from `url_key`, for those that have one.
fn conversation_comments(
    items: Option<&Value>,
    prefix: &str,
    date_key: &str,
    url_key: Option<&str>,
) -> Vec<GhPrComment> {
    let Some(items) = items.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let body = item.get("body").and_then(Value::as_str)?.trim();
            (!body.is_empty()).then(|| GhPrComment {
                id: item
                    .get("id")
                    .and_then(Value::as_str)
                    .map_or_else(|| format!("{prefix}-{idx}"), str::to_owned),
                author: login(item, "author"),
                body: body.to_owned(),
                path: None,
                line: None,
                outdated: false,
                before: false,
                created_at: text(item, date_key),
                url: url_key.map_or_else(String::new, |key| text(item, key)),
                is_review_comment: false,
            })
        })
        .collect()
}

/// The JSON `gh pr view --json` printed.
fn pr_view_json(printed: &str) -> Result<Value> {
    serde_json::from_str(printed).map_err(|error| Error::GitHub {
        command: "gh pr view".to_owned(),
        message: format!("invalid JSON: {error}"),
    })
}

/// The string `item` holds at `key`, or an empty one.
fn text(item: &Value, key: &str) -> String {
    item.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// The `login` of the user `item` holds at `key` (`author`, say), or an empty one.
fn login(item: &Value, key: &str) -> String {
    item.get(key)
        .and_then(|user| user.get("login"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

/// The `field` of each object of the list `item` holds at `key`: the `name` of each label, the
/// `login` of each assignee.
fn names_in(item: &Value, key: &str, field: &str) -> Vec<String> {
    item.get(key)
        .and_then(Value::as_array)
        .map_or_default(|list| {
            list.iter()
                .filter_map(|entry| entry.get(field).and_then(Value::as_str).map(str::to_owned))
                .collect()
        })
}

/// Fetches full pull request detail (metadata, unified diff, CI checks, and comments) for the
/// manual PR diff viewer. With `diff` given, the diff a review read, it is the detail's, and
/// GitHub's is not asked for: it would be thrown away, and GitHub refuses one past 300 files.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails or returns unreadable JSON, for the pull request or its
/// diff when asked for. The inline review comments failing is not one: the detail carries why,
/// in `comments_error`, so the diff is still shown.
pub(crate) fn pr_detail(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
    diff: Option<String>,
) -> Result<GhPrDetail> {
    let num = number.to_string();
    let (view_res, diff_res, comments) = std::thread::scope(|scope| {
        let diff_handle = scope.spawn(move || match diff {
            Some(diff) => Ok(diff),
            None => pr_diff(program, dir, search_path, number),
        });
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
        let inline = inline_handle
            .join()
            .expect("the inline comments thread does not panic");
        (view_res, diff_res, inline)
    });
    let val = pr_view_json(&view_res?)?;
    let str_field = |key: &str| text(&val, key);
    let diff = diff_res?;
    let (mut comments, comments_error) = match comments {
        Ok(comments) => (comments, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };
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
        comments_error,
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
/// placement with HTTP 422) are automatically folded into a `### Line comments` section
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

    let (inline, folded) = partition_comments(review.comments, review.diff, review.commit_id);
    let (combined_body, left) = append_folded_comments(review.body, &folded, review.commit_id);
    // What a post of `inline` inline, and `folded` in the body, did.
    let outcome = |inline_posted| PrReviewOutcome {
        inline_posted,
        folded_into_body: folded.len() - left,
        left_out: indexes_of(review.comments, &folded[folded.len() - left..]),
        not_recorded: None,
    };
    // GitHub requires a body with a comment or a request for changes, inline comments or not.
    let combined_body = posted_body(review.verdict, &combined_body).to_owned();

    if inline.is_empty() {
        let landing = Landing::before(program, dir, search_path, None, review.number);
        settle(
            submit_body_only_review(program, dir, search_path, review, &combined_body),
            landing.as_ref(),
            review.verdict,
            posted_body(review.verdict, &combined_body),
        )?;
        return Ok(outcome(0));
    }

    let repo = resolve_repo(program, dir, search_path)?;
    let landing = Landing::before(program, dir, search_path, Some(repo.clone()), review.number);
    let input = build_review_payload(review, &inline, combined_body.clone());
    let endpoint = format!("repos/{}/pulls/{}/reviews", repo.slug, review.number);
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
    match run(program, dir, search_path, &args, Some(&input)) {
        Ok(_) => Ok(outcome(inline.len())),
        Err(Error::GitHub { message, .. })
            if message.contains("HTTP 422") || message.contains("Unprocessable Entity") =>
        {
            // PR head moved or GitHub rejected an inline line; fall back to body-only so the
            // engineer's review is still posted intact. That review is on the head, wherever
            // it is now, so every comment names the commit its line is on.
            let all_refs: Vec<&PrReviewComment> = review.comments.iter().collect();
            let (fallback, left) =
                fold_comments(review.body, &all_refs, review.commit_id, Naming::Every);
            settle(
                submit_body_only_review(program, dir, search_path, review, &fallback),
                landing.as_ref(),
                review.verdict,
                posted_body(review.verdict, &fallback),
            )?;
            Ok(PrReviewOutcome {
                inline_posted: 0,
                folded_into_body: review.comments.len() - left,
                left_out: indexes_of(review.comments, &all_refs[all_refs.len() - left..]),
                not_recorded: None,
            })
        }
        Err(error) => {
            settle(Err(error), landing.as_ref(), review.verdict, &combined_body)?;
            Ok(outcome(inline.len()))
        }
    }
}

/// Whether `gh` gave up waiting on a call ([`GH_TIMEOUT`]): GitHub may have done it anyway.
fn timed_out(error: &Error) -> bool {
    matches!(error, Error::GitHub { message, .. } if message.starts_with("timed out after"))
}

/// How long after a review post timed out its pull request's reviews are read: GitHub may
/// still be saving it. Tests have no GitHub to wait for.
#[cfg(not(test))]
const LANDING_WAIT: Duration = Duration::from_secs(3);
#[cfg(test)]
const LANDING_WAIT: Duration = Duration::ZERO;

/// What a review post that times out is checked against: its pull request's reviews before it.
/// A post that timed out may have landed, and a retry would post it twice. Only what must be
/// read before the post is: who posts is asked once one times out, as it is the same then.
struct Landing {
    program: PathBuf,
    dir: PathBuf,
    search_path: OsString,
    repo: GhRepo,
    number: u64,
    before: HashSet<u64>,
}

impl Landing {
    /// Taken before the post; `None` when what it needs cannot be read, and a post that times
    /// out then fails as it is.
    fn before(
        program: &Path,
        dir: &Path,
        search_path: &OsStr,
        repo: Option<GhRepo>,
        number: u64,
    ) -> Option<Self> {
        let repo = match repo {
            Some(repo) => repo,
            None => resolve_repo(program, dir, search_path).ok()?,
        };
        let before = list_reviews(program, dir, search_path, &repo, number)?
            .iter()
            .filter_map(|posted| posted.get("id")?.as_u64())
            .collect();
        Some(Self {
            program: program.to_owned(),
            dir: dir.to_owned(),
            search_path: search_path.to_owned(),
            repo,
            number,
            before,
        })
    }

    /// Whether, after `wait`, the pull request holds a review it did not before, by the same
    /// user, with `verdict` and `body`: the one the post made. Any failure to tell is a no, so
    /// the engineer sees the timeout.
    fn landed(&self, verdict: PrReviewVerdict, body: &str, wait: Duration) -> bool {
        std::thread::sleep(wait);
        let Some(login) =
            current_user(&self.program, &self.dir, &self.search_path, &self.repo.host)
        else {
            return false;
        };
        let Some(reviews) = list_reviews(
            &self.program,
            &self.dir,
            &self.search_path,
            &self.repo,
            self.number,
        ) else {
            return false;
        };
        reviews.iter().any(|posted| {
            let text = |key: &str| posted.get(key).and_then(Value::as_str);
            posted
                .get("id")
                .and_then(Value::as_u64)
                .is_some_and(|id| !self.before.contains(&id))
                && posted.pointer("/user/login").and_then(Value::as_str) == Some(login.as_str())
                && text("state") == Some(verdict.posted_state())
                && text("body").map(str::trim) == Some(body.trim())
        })
    }
}

/// Every review of pull request `number`, or `None` when they cannot be read.
fn list_reviews(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    repo: &GhRepo,
    number: u64,
) -> Option<Vec<Value>> {
    let endpoint = format!("repos/{}/pulls/{number}/reviews?per_page=100", repo.slug);
    let args = ["api", "--paginate", &endpoint, "--hostname", &repo.host];
    let printed = run(program, dir, search_path, &args, None).ok()?;
    json_pages(&printed)
}

/// A repository as `gh` resolves it in a directory: the host it is on, and its `owner/name`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct GhRepo {
    host: String,
    slug: String,
}

type ResolvedRepoCache = std::sync::Mutex<
    std::collections::HashMap<
        (std::path::PathBuf, std::path::PathBuf),
        (crate::repo::FileStamp, GhRepo),
    >,
>;

/// Cached `gh repo view` lookups keyed by `(program, dir)` and stamped with the repository's
/// `.git/config` [`crate::repo::FileStamp`], avoiding an extra GitHub API round-trip on every PR
/// state check or review action while invalidating whenever the config changes (including in
/// linked git worktrees).
fn resolved_repo_cache() -> &'static ResolvedRepoCache {
    static CACHE: std::sync::OnceLock<ResolvedRepoCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn git_config_stamp(dir: &Path) -> Option<crate::repo::FileStamp> {
    let dot_git = dir.join(".git");
    let config = if dot_git.is_dir() {
        dot_git.join("config")
    } else if dot_git.is_file() {
        let content = std::fs::read_to_string(&dot_git).ok()?;
        let gitdir = content.trim().strip_prefix("gitdir:")?.trim();
        let git_path = Path::new(gitdir);
        let resolved = if git_path.is_absolute() {
            git_path.to_path_buf()
        } else {
            dir.join(git_path)
        };
        let common = std::fs::read_to_string(resolved.join("commondir"))
            .ok()
            .map(|c| {
                let p = Path::new(c.trim());
                if p.is_absolute() {
                    p.to_path_buf()
                } else {
                    resolved.join(p)
                }
            })
            .unwrap_or(resolved);
        common.join("config")
    } else {
        return None;
    };
    crate::repo::FileStamp::at(&config)
}

/// The repository `gh` works on in `dir`, read from its web address (`gh repo view --json
/// url`), so a call to `gh api`, which goes to github.com unless told a host, can name both.
fn resolve_repo(program: &Path, dir: &Path, search_path: &OsStr) -> Result<GhRepo> {
    let stamp = git_config_stamp(dir);
    let key = (program.to_path_buf(), dir.to_path_buf());
    if let Some(current_stamp) = stamp
        && let Ok(cache) = resolved_repo_cache().lock()
        && let Some((cached_stamp, repo)) = cache.get(&key)
        && *cached_stamp == current_stamp
    {
        return Ok(repo.clone());
    }
    let url = run(
        program,
        dir,
        search_path,
        &["repo", "view", "--json", "url", "--jq", ".url"],
        None,
    )?;
    let url = url.trim();
    let repo = url_host(url).and_then(|host| {
        let mut parts = url.split('/').skip(3);
        let (owner, name) = (parts.next()?, parts.next()?);
        let whole = !owner.is_empty() && !name.is_empty() && parts.next().is_none();
        whole.then(|| GhRepo {
            host: host.to_owned(),
            slug: format!("{owner}/{name}"),
        })
    });
    let repo = repo.ok_or_else(|| Error::GitHub {
        command: "gh repo view".to_owned(),
        message: format!("could not read the repository from its address: {url:?}"),
    })?;
    if let Some(current_stamp) = stamp
        && let Ok(mut cache) = resolved_repo_cache().lock()
    {
        if cache.len() >= 128 {
            cache.clear();
        }
        cache.insert(key, (current_stamp, repo.clone()));
    }
    Ok(repo)
}

/// The host of a GitHub web address (`https://<host>/...`), as `gh api --hostname` takes it.
pub(crate) fn url_host(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let host = rest.split('/').next()?;
    (!host.is_empty()
        && !host.starts_with('-')
        && !host.contains('/')
        && !host.contains(char::is_whitespace))
    .then_some(host)
}

/// The host of a git remote URL (`https://host/...`, `ssh://git@host/...`, or `git@host:...`).
pub(crate) fn remote_url_host(url: &str) -> Option<&str> {
    let trimmed = url.trim();
    let host = if let Some(after) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("ssh://"))
        .or_else(|| trimmed.strip_prefix("git://"))
    {
        let authority = after.split('/').next()?;
        let host_port = authority.rsplit('@').next().unwrap_or(authority);
        if let Some(after_open) = host_port.strip_prefix('[') {
            let end = after_open.find(']')?;
            &host_port[..=end + 1]
        } else {
            host_port.split(':').next()?
        }
    } else if let Some((_, after)) = trimmed.split_once('@') {
        if let Some(after_open) = after.strip_prefix('[') {
            let end = after_open.find(']')?;
            &after[..=end + 1]
        } else {
            after.split(':').next()?
        }
    } else {
        return None;
    };
    (!host.is_empty()
        && !host.starts_with('-')
        && !host.contains('/')
        && !host.contains(char::is_whitespace))
    .then_some(host)
}

fn normalize_review_path(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix("./").unwrap_or(trimmed)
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
            obj.insert(
                "path".to_owned(),
                Value::String(normalize_review_path(&c.path).to_owned()),
            );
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
    run(
        program,
        dir,
        search_path,
        &args,
        Some(posted_body(review.verdict, body)),
    )
    .map(drop)
}

/// The body a review is posted with: `body`, or a line saying what it did when it is blank.
fn posted_body(verdict: PrReviewVerdict, body: &str) -> &str {
    if body.trim().is_empty() {
        match verdict {
            PrReviewVerdict::Approve => "Approved via Postil.",
            PrReviewVerdict::RequestChanges => "Changes requested via Postil.",
            PrReviewVerdict::Comment => "Reviewed via Postil.",
        }
    } else {
        body
    }
}

/// `posted`, or `Ok` when it timed out and `landing` finds the review it made, with `body`,
/// after all.
fn settle(
    posted: Result<()>,
    landing: Option<&Landing>,
    verdict: PrReviewVerdict,
    body: &str,
) -> Result<()> {
    match posted {
        Err(error)
            if timed_out(&error)
                && landing.is_some_and(|landing| landing.landed(verdict, body, LANDING_WAIT)) =>
        {
            Ok(())
        }
        posted => posted,
    }
}

fn partition_comments<'a>(
    comments: &'a [PrReviewComment],
    diff: Option<&str>,
    commit_id: Option<&str>,
) -> (Vec<&'a PrReviewComment>, Vec<&'a PrReviewComment>) {
    // Written on another commit's diff: its line may hold other code at the review's.
    let (comments, mut folded): (Vec<_>, Vec<_>) = comments
        .iter()
        .partition(|c| !on_another_commit(c, commit_id));
    let Some(diff) = diff else {
        return (comments, folded);
    };
    let index = diff_commentable_hunks(diff);
    let mut inline = Vec::new();
    for c in comments {
        let path = normalize_review_path(&c.path);
        let valid_start = c.start_line.filter(|&s| s >= 1 && s < c.line);
        let in_hunk = index.get(path).is_some_and(|hunks| {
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

/// The most characters of a review's body Postil sends: GitHub refuses a body past 65,536,
/// and a refused review is lost whole. Room is left for the note of what was cut.
const MAX_REVIEW_BODY: usize = 60_000;

/// What a review body cut at [`MAX_REVIEW_BODY`] ends with.
const CUT_NOTE: &str = "\n\n(The review goes on past GitHub's limit; the rest is cut.)";

/// `body` and, under it, the comments `folded` out of the review's diff, each a list item
/// naming its file and line, and the commit it was written on when not `commit_id`, the one
/// the review is posted against; at most [`MAX_REVIEW_BODY`] characters. A body too long is
/// cut, and the comments that do not fit are left out whole and counted. Returns the text and
/// how many comments were left out: the last of `folded`.
fn append_folded_comments(
    body: &str,
    folded: &[&PrReviewComment],
    commit_id: Option<&str>,
) -> (String, usize) {
    fold_comments(body, folded, commit_id, Naming::Others)
}

/// Which folded comments name the commit they were written on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Naming {
    /// Those written on another commit than the review's.
    Others,
    /// All of them, a comment saved with none naming the review's: for a review posted on
    /// the pull request's head, which may have moved past the commit the lines are on.
    Every,
}

/// [`append_folded_comments`], naming commits as `naming` says.
fn fold_comments(
    body: &str,
    folded: &[&PrReviewComment],
    commit_id: Option<&str>,
    naming: Naming,
) -> (String, usize) {
    let trimmed = body.trim();
    // Room is kept for the notes of what was cut and left out.
    let mut text: String = trimmed.chars().take(MAX_REVIEW_BODY - 1_000).collect();
    if text.len() < trimmed.len() {
        text.push_str(CUT_NOTE);
    }
    let length = text.chars().count();
    if folded.is_empty() {
        return (text, 0);
    }
    let heading = "### Line comments\n";
    let mut section = String::from(heading);
    let mut section_length = heading.len();
    let gap = if text.is_empty() { 0 } else { 2 };
    let mut left_out = 0usize;
    for c in folded {
        let line = folded_line(c, commit_id, naming);
        let line_length = line.chars().count();
        if left_out == 0 && length + gap + section_length + line_length <= MAX_REVIEW_BODY {
            section.push_str(&line);
            section_length += line_length;
        } else {
            left_out += 1;
        }
    }
    if left_out > 0 {
        section.push_str(&format!(
            "- ({left_out} more comment{} did not fit in the review)\n",
            if left_out == 1 { "" } else { "s" }
        ));
    }
    let text = if text.is_empty() {
        section
    } else {
        format!("{text}\n\n{section}")
    };
    (text, left_out)
}

/// Comment `c` as a list item of the review's body: its file and line (in the old file for one
/// on a removed line), the commit it was written on when not `commit_id`, and its words, a
/// line after the first indented so the item holds them all.
fn folded_line(c: &PrReviewComment, commit_id: Option<&str>, naming: Naming) -> String {
    let path = c.path.trim();
    let mut loc = match c.start_line {
        Some(start) if start >= 1 && start < c.line => format!("{path}:{start}-{}", c.line),
        _ => format!("{path}:{}", c.line),
    };
    if c.side == PrCommentSide::Left {
        loc.push_str(", removed");
    }
    let written = match naming {
        Naming::Others if on_another_commit(c, commit_id) => c.commit.as_deref(),
        Naming::Others => None,
        Naming::Every => c.commit.as_deref().or(commit_id),
    };
    let commit = written.map_or_else(String::new, |written| {
        format!(" (on {})", written.get(..7).unwrap_or(written))
    });
    let words = c.body.trim().replace('\n', "\n  ");
    format!("- **`{loc}`**{commit}: {words}\n")
}

/// Whether comment `c` was written on another commit's diff than `commit_id`, the review's:
/// one saved with no commit, or a review with none, is taken as on it.
fn on_another_commit(c: &PrReviewComment, commit_id: Option<&str>) -> bool {
    matches!((c.commit.as_deref(), commit_id), (Some(written), Some(id)) if written != id)
}

/// The index in `all` of each of `some`, comments of `all`.
fn indexes_of(all: &[PrReviewComment], some: &[&PrReviewComment]) -> Vec<usize> {
    some.iter()
        .filter_map(|c| all.iter().position(|a| std::ptr::eq(a, *c)))
        .collect()
}

/// The repository path a diff's `--- ` or `+++ ` header names, `prefix` (`a/` or `b/`) taken
/// off: Git quotes a name with unusual characters in C style, `"b/sp\303\251c.rs"`. A name
/// without the prefix (a diff made with `--no-prefix`) is taken as it is.
fn diff_header_path(raw: &str, prefix: &str) -> String {
    let name = unquote_c_style(raw).unwrap_or_else(|| raw.to_owned());
    name.strip_prefix(prefix)
        .map_or(name.clone(), str::to_owned)
}

/// A name Git quoted in C style, its escapes undone; `None` for a name not quoted.
fn unquote_c_style(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    let mut bytes = Vec::with_capacity(inner.len());
    let mut chars = inner.bytes().peekable();
    while let Some(byte) = chars.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        let escaped = chars.next()?;
        bytes.push(match escaped {
            b'0'..=b'7' => {
                let mut value = u32::from(escaped - b'0');
                for _ in 0..2 {
                    let digit = chars.next_if(|d| (b'0'..=b'7').contains(d))?;
                    value = value * 8 + u32::from(digit - b'0');
                }
                u8::try_from(value).ok()?
            }
            b'a' => 0x07,
            b'b' => 0x08,
            b't' => b'\t',
            b'n' => b'\n',
            b'v' => 0x0b,
            b'f' => 0x0c,
            b'r' => b'\r',
            other => other,
        });
    }
    String::from_utf8(bytes).ok()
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
            let mut consumed = true;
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
                } else if line.starts_with(' ') || line.is_empty() {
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
                    consumed = false;
                }
            }
            if consumed {
                continue;
            }
        }

        if line.starts_with("diff --git ") {
            current_path = None;
        } else if let Some(rest) = line.strip_prefix("+++ ") {
            let raw = rest.trim();
            current_path = if raw == "/dev/null" {
                current_path.take()
            } else {
                Some(diff_header_path(raw, "b/"))
            };
        } else if let Some(rest) = line.strip_prefix("--- ") {
            let raw = rest.trim();
            if raw != "/dev/null" {
                current_path = Some(diff_header_path(raw, "a/"));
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
    Some(GhIssue {
        number: item.get("number").and_then(Value::as_u64)?,
        title: text(item, "title"),
        body: text(item, "body"),
        url: text(item, "url"),
        labels: names_in(item, "labels", "name"),
        assignees: names_in(item, "assignees", "login"),
        author: login(item, "author"),
        created_at: text(item, "createdAt"),
        updated_at: text(item, "updatedAt"),
    })
}

fn parse_issues_json(stdout: &str) -> std::result::Result<Vec<GhIssue>, String> {
    let raw: Vec<Value> = serde_json::from_str(stdout).map_err(|e| format!("invalid JSON: {e}"))?;
    Ok(raw.iter().filter_map(parse_issue_value).collect())
}

fn parse_prs_json(stdout: &str) -> std::result::Result<Vec<GhPr>, String> {
    let raw: Vec<Value> = serde_json::from_str(stdout).map_err(|e| format!("invalid JSON: {e}"))?;
    Ok(raw.iter().filter_map(parse_pr_value).collect())
}

fn parse_pr_value(item: &Value) -> Option<GhPr> {
    let count = |key: &str| item.get(key).and_then(Value::as_u64).unwrap_or(0);
    let rollup = item.get("statusCheckRollup");
    Some(GhPr {
        number: item.get("number").and_then(Value::as_u64)?,
        title: text(item, "title"),
        body: text(item, "body"),
        url: text(item, "url"),
        labels: names_in(item, "labels", "name"),
        assignees: names_in(item, "assignees", "login"),
        author: login(item, "author"),
        head_ref: text(item, "headRefName"),
        head_oid: text(item, "headRefOid"),
        base_ref: text(item, "baseRefName"),
        is_draft: item
            .get("isDraft")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        mergeable: text(item, "mergeable"),
        review_decision: text(item, "reviewDecision"),
        checks_state: summarize_checks(rollup),
        checks: parse_checks(rollup),
        additions: count("additions"),
        deletions: count("deletions"),
        changed_files: count("changedFiles"),
        created_at: text(item, "createdAt"),
        updated_at: text(item, "updatedAt"),
    })
}

fn parse_checks(rollup: Option<&Value>) -> Vec<GhCheck> {
    let Some(items) = rollup.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(items.len());
    for entry in items {
        let get_str = |key: &str| text(entry, key);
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
    let (mut saw_pending, mut saw_failure, mut saw_pass) = (false, false, false);
    // Pending on someone's approval (a deployment's protection rule): it may wait for days,
    // and hides no failure meanwhile.
    let mut saw_waiting = false;
    for entry in items {
        let non_empty = |key: &str| {
            entry
                .get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        };
        // A check run that has not completed is pending, whatever its status says (`QUEUED`,
        // `IN_PROGRESS`, `WAITING` on a deployment's approval, `REQUESTED`, or one GitHub adds):
        // counted as passed, it would let the Hub skip the fetch that sees it fail.
        if let Some(status) = non_empty("status").filter(|status| *status != "COMPLETED") {
            if status == "WAITING" {
                saw_waiting = true;
            } else {
                saw_pending = true;
            }
            continue;
        }
        let state = non_empty("conclusion")
            .or_else(|| non_empty("state"))
            .unwrap_or("");
        match CheckOutcome::of(state) {
            CheckOutcome::Failed => saw_failure = true,
            CheckOutcome::Pending => saw_pending = true,
            CheckOutcome::Passed => saw_pass = true,
            CheckOutcome::Neither => {}
        }
    }
    // Failing only once the checks settle: one that fails while others run is reported with
    // them all, so a fix sees every failure and its log is of a finished run. A check that
    // waits on an approval is not running, and does not hold a failure back.
    if saw_pending {
        "pending".to_owned()
    } else if saw_failure {
        "failing".to_owned()
    } else if saw_waiting {
        "pending".to_owned()
    } else if saw_pass {
        "passing".to_owned()
    } else {
        String::new()
    }
}

/// Runs `gh` with `args` in `dir`, writing `input` to its standard input, bounded to `GH_TIMEOUT`,
/// and returns what it printed: an error past [`MAX_GH_OUTPUT`] ([`Keep::Head`]).
fn run(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    args: &[&str],
    input: Option<&str>,
) -> Result<String> {
    run_keeping(program, dir, search_path, args, input, Keep::Head)
}

/// What [`run_keeping`] makes of output past [`MAX_GH_OUTPUT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Keep {
    /// An error: a diff or a JSON list cut short reads as whole, or fails to parse.
    Head,
    /// Its last [`MAX_GH_OUTPUT`] bytes: a log, whose errors are at its end.
    Tail,
}

/// [`run`], keeping of output past [`MAX_GH_OUTPUT`] what `keep` says.
#[expect(
    clippy::too_many_arguments,
    reason = "`run`'s five, and what to keep of a long output"
)]
fn run_keeping(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    args: &[&str],
    input: Option<&str>,
    keep: Keep,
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
        // Strip inherited git repository overrides so `gh`'s internal git lookups target `dir`.
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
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

    // Without a thread to feed or drain it, gh would post an empty body or be taken for one
    // that timed out: it is stopped before it does anything, and that is the error.
    let stop = |child: &mut std::process::Child, error: io::Error| {
        end(child);
        failed(format!("could not start a thread to talk to it: {error}"))
    };
    if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
        let bytes = text.as_bytes().to_vec();
        if let Err(error) = std::thread::Builder::new()
            .name("gh-stdin".to_owned())
            .spawn(move || drop(stdin.write_all(&bytes)))
        {
            return Err(stop(&mut child, error));
        }
    }

    let deadline = Instant::now() + GH_TIMEOUT;
    let pipes = read_pipe(child.stdout.take(), keep)
        .and_then(|out| Ok((out, read_pipe(child.stderr.take(), Keep::Head)?)));
    let (stdout, stderr) = match pipes {
        Ok(pipes) => pipes,
        Err(error) => return Err(stop(&mut child, error)),
    };
    if !wait_pipes(&mut child, [&stdout, &stderr], deadline) {
        end(&mut child);
        return Err(failed(format!(
            "timed out after {} s",
            GH_TIMEOUT.as_secs()
        )));
    }
    let status = wait_gh_until(&mut child, deadline, &failed)?;
    let (stdout, cut) = stdout.text();
    let (stderr, _) = stderr.text();
    // A failure says why first, though it printed too much as well (a diff cut off by a 502):
    // its words, then what it printed. Output that long is no message, and is left out of one;
    // what is shown of either is its end, where the reason is, at most a few KiB.
    if !status.success() {
        let err = message_end(stderr.trim());
        let out = message_end(if cut { "" } else { stdout.trim() });
        let combined = match (err.is_empty(), out.is_empty()) {
            (false, false) => format!("{err} ({out})"),
            (false, true) => err.into_owned(),
            (true, false) => out.into_owned(),
            (true, true) => format!("exited with status {status}"),
        };
        return Err(failed(combined));
    }
    if cut && keep == Keep::Head {
        return Err(failed(format!(
            "it printed more than {} MiB",
            MAX_GH_OUTPUT / (1024 * 1024)
        )));
    }
    Ok(stdout)
}

/// Ends `gh` and whatever it started (its process group), and waits for it to be gone.
fn end(child: &mut std::process::Child) {
    agents::kill_group(child.id());
    drop(child.kill());
    drop(child.wait());
}

fn wait_gh_until(
    child: &mut std::process::Child,
    deadline: Instant,
    failed: &impl Fn(String) -> Error,
) -> Result<std::process::ExitStatus> {
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) => {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    end(child);
                    return Err(failed(format!(
                        "timed out after {} s",
                        GH_TIMEOUT.as_secs()
                    )));
                };
                std::thread::sleep(left.min(Duration::from_millis(10)));
            }
            Err(error) => {
                end(child);
                return Err(failed(error.to_string()));
            }
        }
    }
}

/// The most of a failed command's output an error message holds.
const MAX_MESSAGE_BYTES: usize = 4 * 1024;

/// The end of `text`, at most [`MAX_MESSAGE_BYTES`] of it, starting "…" when cut.
fn message_end(text: &str) -> std::borrow::Cow<'_, str> {
    if text.len() <= MAX_MESSAGE_BYTES {
        return text.into();
    }
    let start = text.ceil_char_boundary(text.len() - MAX_MESSAGE_BYTES);
    format!("…{}", &text[start..]).into()
}

/// How long a pipe of `gh`'s is still read once `gh` has exited. All it wrote is in the pipe
/// by then, so its reader ends at once, unless another process holds the pipe's other end: one
/// `gh` started and left running, or one Postil started on another thread between making the
/// pipe and marking it close-on-exec (macOS has no `pipe2`). Waiting out [`GH_TIMEOUT`] for
/// that process would turn a call that succeeded into one that timed out.
const PIPE_GRACE: Duration = Duration::from_secs(1);

/// How often [`wait_pipes`] looks whether `gh` has exited while its pipes are still open.
const EXIT_POLL: Duration = Duration::from_millis(50);

/// What has been read of a pipe so far, within [`MAX_GH_OUTPUT`].
#[derive(Debug, Default)]
struct Held {
    /// The bytes kept.
    bytes: Vec<u8>,
    /// Whether there were more than are kept.
    more: bool,
}

impl Held {
    /// Takes in the next `chunk` read, keeping `max` bytes: the first, or the last as `keep`
    /// says. Of the last, up to twice that is held before the front is let go, so each byte is
    /// moved at most once.
    fn push(&mut self, chunk: &[u8], keep: Keep, max: usize) {
        match keep {
            Keep::Head => {
                let room = max.saturating_sub(self.bytes.len()).min(chunk.len());
                self.bytes.extend_from_slice(&chunk[..room]);
                self.more |= room < chunk.len();
            }
            Keep::Tail => {
                self.bytes.extend_from_slice(chunk);
                if self.bytes.len() > max.saturating_mul(2) {
                    self.bytes.drain(..self.bytes.len() - max);
                    self.more = true;
                }
            }
        }
    }

    /// The at most `max` bytes kept, and whether there were more.
    fn take(&mut self, max: usize) -> (Vec<u8>, bool) {
        let mut bytes = std::mem::take(&mut self.bytes);
        if bytes.len() > max {
            bytes.drain(..bytes.len() - max);
            self.more = true;
        }
        (bytes, self.more)
    }
}

/// A pipe of `gh`'s being read on a thread of its own ([`read_pipe`]).
#[derive(Debug)]
struct PipeReader {
    /// What the thread has read so far.
    held: Arc<Mutex<Held>>,
    /// Hung up on when the pipe ended: nothing is ever sent.
    ended: mpsc::Receiver<()>,
}

impl PipeReader {
    /// What was read, as text, and whether there was more than [`MAX_GH_OUTPUT`].
    fn text(&self) -> (String, bool) {
        let (bytes, more) = lock(&self.held).take(max_output());
        (String::from_utf8_lossy(&bytes).into_owned(), more)
    }
}

/// [`MAX_GH_OUTPUT`] as a length.
fn max_output() -> usize {
    usize::try_from(MAX_GH_OUTPUT).unwrap_or(usize::MAX)
}

/// Locks `mutex`, taking the value as it is if a thread panicked holding it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads `pipe` to its end on a thread of its own, keeping [`MAX_GH_OUTPUT`] bytes of it, the
/// first or the last as `keep` says. The rest is read and dropped so `gh` is never stuck
/// writing.
///
/// # Errors
///
/// When the thread cannot be started.
fn read_pipe(pipe: Option<impl Read + Send + 'static>, keep: Keep) -> io::Result<PipeReader> {
    let held = Arc::new(Mutex::new(Held::default()));
    let (tx, ended) = mpsc::channel();
    if let Some(mut pipe) = pipe {
        let held = Arc::clone(&held);
        std::thread::Builder::new()
            .name("gh-output".to_owned())
            .spawn(move || {
                read_into(&mut pipe, &held, keep, max_output());
                drop(tx);
            })?;
    }
    Ok(PipeReader { held, ended })
}

/// Reads `pipe` to its end into `held`, which keeps `max` bytes of it as `keep` says. An
/// interrupted read is asked again; any other error ends the output there.
fn read_into(pipe: &mut impl Read, held: &Mutex<Held>, keep: Keep, max: usize) {
    let mut chunk = vec![0; 64 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => lock(held).push(&chunk[..n], keep, max),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
}

/// Waits for `gh`'s pipes to end, and says whether they did before `deadline`. Once `gh` has
/// exited, a pipe still open gets [`PIPE_GRACE`] and is then taken as ended with what was read
/// of it: its reader thread stays until whoever holds the pipe lets go.
fn wait_pipes(child: &mut std::process::Child, pipes: [&PipeReader; 2], deadline: Instant) -> bool {
    let mut limit = deadline;
    let mut exited = false;
    for pipe in pipes {
        loop {
            let left = limit.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return exited;
            }
            match pipe.ended.recv_timeout(left.min(EXIT_POLL)) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if !exited && matches!(child.try_wait(), Ok(Some(_))) {
                        exited = true;
                        limit = deadline.min(Instant::now() + PIPE_GRACE);
                    }
                }
            }
        }
    }
    true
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

        // A deployment waiting for approval, or a run only requested, has not passed.
        for status in ["WAITING", "REQUESTED", "SOMETHING_NEW"] {
            let waiting = serde_json::json!([
                { "conclusion": "SUCCESS", "status": "COMPLETED" },
                { "conclusion": "", "status": status }
            ]);
            assert_eq!(summarize_checks(Some(&waiting)), "pending", "{status}");
        }
        // A commit status (no `status` key) goes by its `state`.
        let statuses = serde_json::json!([{ "state": "PENDING" }, { "state": "SUCCESS" }]);
        assert_eq!(summarize_checks(Some(&statuses)), "pending");
        let passed = serde_json::json!([{ "state": "SUCCESS" }]);
        assert_eq!(summarize_checks(Some(&passed)), "passing");
        // A failure while another check runs is not settled yet; once it ends, it fails.
        let failed_early = serde_json::json!([
            { "conclusion": "FAILURE", "status": "COMPLETED" },
            { "conclusion": "", "status": "IN_PROGRESS" }
        ]);
        assert_eq!(summarize_checks(Some(&failed_early)), "pending");
        let failed = serde_json::json!([
            { "conclusion": "FAILURE", "status": "COMPLETED" },
            { "conclusion": "SUCCESS", "status": "COMPLETED" }
        ]);
        assert_eq!(summarize_checks(Some(&failed)), "failing");
        // Beside a check that waits on an approval only, a failure is a failure now.
        let failed_waiting = serde_json::json!([
            { "conclusion": "FAILURE", "status": "COMPLETED" },
            { "conclusion": "", "status": "WAITING" }
        ]);
        assert_eq!(summarize_checks(Some(&failed_waiting)), "failing");
        // A run cancelled, or one awaiting a maintainer's approval, fails nothing.
        for conclusion in ["CANCELLED", "ACTION_REQUIRED"] {
            let checks = serde_json::json!([
                { "conclusion": conclusion, "status": "COMPLETED" },
                { "conclusion": "SUCCESS", "status": "COMPLETED" }
            ]);
            assert_eq!(summarize_checks(Some(&checks)), "passing", "{conclusion}");
            let check = GhCheck {
                name: String::new(),
                status: "COMPLETED".to_owned(),
                conclusion: conclusion.to_owned(),
                details_url: String::new(),
                workflow_name: String::new(),
            };
            assert!(!check.is_failing(), "{conclusion}");
        }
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
    fn a_comment_written_on_another_commit_is_folded_naming_it_and_one_left_out_is_told() {
        let diff = "--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n-a\n+b\n c\n";
        let on = |commit: Option<&str>, side, body: &str| PrReviewComment {
            path: "x.rs".to_owned(),
            line: 1,
            start_line: None,
            side,
            body: body.to_owned(),
            commit: commit.map(str::to_owned),
        };
        let comments = [
            on(Some("abc1234567"), PrCommentSide::Right, "here"),
            on(Some("0ld0000000"), PrCommentSide::Right, "first\n\nsecond"),
            on(None, PrCommentSide::Left, "saved before a commit was"),
            on(Some("0ld0000000"), PrCommentSide::Left, "removed"),
        ];
        let (inline, folded) = partition_comments(&comments, Some(diff), Some("abc1234567"));
        let bodies =
            |list: &[&PrReviewComment]| list.iter().map(|c| c.body.clone()).collect::<Vec<_>>();
        assert_eq!(bodies(&inline), ["here", "saved before a commit was"]);
        assert_eq!(bodies(&folded), ["first\n\nsecond", "removed"]);
        // With no commit to compare, every comment is placed by the diff alone.
        assert_eq!(partition_comments(&comments, Some(diff), None).0.len(), 4);

        // A range names its first line too; a start that is no start is left out.
        let ranged = |start| PrReviewComment {
            start_line: start,
            line: 5,
            ..on(None, PrCommentSide::Right, "r")
        };
        let lines: Vec<String> = [Some(3), Some(0), Some(5), Some(6), None]
            .into_iter()
            .map(|start| folded_line(&ranged(start), None, Naming::Others))
            .collect();
        assert_eq!(
            lines,
            [
                "- **`x.rs:3-5`**: r\n",
                "- **`x.rs:5`**: r\n",
                "- **`x.rs:5`**: r\n",
                "- **`x.rs:5`**: r\n",
                "- **`x.rs:5`**: r\n",
            ]
        );

        let (body, left) = append_folded_comments("S", &folded, Some("abc1234567"));
        assert_eq!(left, 0);
        assert_eq!(
            body,
            "S\n\n### Line comments\n- **`x.rs:1`** (on 0ld0000): first\n  \n  second\n\
             - **`x.rs:1, removed`** (on 0ld0000): removed\n"
        );
        // One written on the review's own commit names none.
        assert_eq!(
            folded_line(&comments[0], Some("abc1234567"), Naming::Others),
            "- **`x.rs:1`**: here\n"
        );

        // A body at its limit leaves the folded comments out, and says which.
        let long = "x".repeat(MAX_REVIEW_BODY);
        let (_, left) = append_folded_comments(&long, &folded, Some("abc1234567"));
        assert_eq!(left, 0, "room is kept for them");
        let many: Vec<PrReviewComment> = (0..40)
            .map(|n| {
                on(
                    Some("0ld0000000"),
                    PrCommentSide::Right,
                    &"w".repeat(100 + n),
                )
            })
            .collect();
        let refs: Vec<&PrReviewComment> = many.iter().collect();
        let (_, left) = append_folded_comments(&long, &refs, Some("abc1234567"));
        assert!(left > 0 && left < 40, "{left}");
        assert_eq!(
            indexes_of(&many, &refs[refs.len() - left..]),
            (40 - left..40).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_draft_s_commit_is_kept_with_it_and_never_sent_to_github() {
        let saved = r#"{"path":"x.rs","line":3,"side":"RIGHT","body":"c","commit":"abc"}"#;
        let comment: PrReviewComment = serde_json::from_str(saved).unwrap();
        assert_eq!(comment.commit.as_deref(), Some("abc"));
        assert_eq!(
            serde_json::to_value(&comment).unwrap()["commit"],
            "abc",
            "saved with the draft"
        );
        let review = PrReviewSubmission {
            number: 1,
            verdict: PrReviewVerdict::Comment,
            body: "b",
            comments: std::slice::from_ref(&comment),
            commit_id: None,
            diff: None,
        };
        let payload: Value =
            serde_json::from_str(&build_review_payload(&review, &[&comment], "b".to_owned()))
                .unwrap();
        assert_eq!(payload["comments"][0]["path"], "x.rs", "{payload}");
        assert!(payload["comments"][0].get("commit").is_none(), "{payload}");
    }

    #[test]
    fn a_range_s_start_must_be_in_the_hunk_and_one_that_is_no_start_is_left_out() {
        let diff = "--- a/x.rs\n+++ b/x.rs\n@@ -10,2 +10,3 @@\n a\n+b\n c\n";
        let at = |start| PrReviewComment {
            path: "x.rs".to_owned(),
            line: 12,
            start_line: start,
            side: PrCommentSide::Right,
            body: "c".to_owned(),
            commit: None,
        };
        let comments = [
            at(Some(10)),
            at(Some(5)),
            at(Some(0)),
            at(Some(12)),
            at(Some(20)),
        ];
        let (inline, folded) = partition_comments(&comments, Some(diff), None);
        let starts =
            |list: &[&PrReviewComment]| list.iter().map(|c| c.start_line).collect::<Vec<_>>();
        // From 5, the range reaches past the hunk; 0, 12 and 20 do not start a range at all.
        assert_eq!(starts(&folded), [Some(5)]);
        assert_eq!(starts(&inline), [Some(10), Some(0), Some(12), Some(20)]);
    }

    #[test]
    fn a_diff_s_paths_are_read_from_its_headers_whatever_folder_or_characters_they_hold() {
        let diff = "\
diff --git a/a/x.rs b/a/x.rs
--- a/a/x.rs
+++ b/a/x.rs
@@ -1 +1 @@
-x
+y
diff --git \"a/sp\\303\\251c \\\"q\\\".rs\" \"b/sp\\303\\251c \\\"q\\\".rs\"
--- \"a/sp\\303\\251c \\\"q\\\".rs\"
+++ \"b/sp\\303\\251c \\\"q\\\".rs\"
@@ -1 +1 @@
-x
+y
diff --git a/gone.rs b/gone.rs
--- a/b/gone.rs
+++ /dev/null
@@ -1 +0,0 @@
-x
";
        let index = diff_commentable_hunks(diff);
        let mut paths: Vec<&str> = index.keys().map(String::as_str).collect();
        paths.sort_unstable();
        assert_eq!(paths, ["a/x.rs", "b/gone.rs", "spéc \"q\".rs"]);
        let on = |path: &str, line, side| PrReviewComment {
            path: path.to_owned(),
            line,
            start_line: None,
            side,
            body: "c".to_owned(),
            commit: None,
        };
        let comments = [
            on("a/x.rs", 1, PrCommentSide::Right),
            on("./a/x.rs", 1, PrCommentSide::Right),
            on("x.rs", 1, PrCommentSide::Right),
            on("b/gone.rs", 1, PrCommentSide::Left),
        ];
        let (inline, folded) = partition_comments(&comments, Some(diff), None);
        assert_eq!(inline.len(), 3, "{inline:?}");
        assert_eq!(folded[0].path, "x.rs");

        assert_eq!(
            unquote_c_style(r#""\a\b\t\n\v\f\r\\\"""#).unwrap(),
            "\x07\x08\t\n\x0b\x0c\r\\\""
        );
        assert_eq!(unquote_c_style("plain"), None);
        assert_eq!(
            unquote_c_style(r#""cut\""#),
            None,
            "an escape with nothing after"
        );
        assert_eq!(
            unquote_c_style(r#""\40""#),
            None,
            "an octal escape takes three digits"
        );
        assert_eq!(unquote_c_style(r#""\777""#), None, "past a byte");
        assert_eq!(unquote_c_style(r#""\377""#), None, "not UTF-8");
        assert_eq!(diff_header_path("x.rs", "b/"), "x.rs", "--no-prefix");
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
                commit: None,
            },
            PrReviewComment {
                path: "src/lib.rs".to_owned(),
                line: 12,
                start_line: None,
                side: PrCommentSide::Left,
                body: "Deleted line after -- comment".to_owned(),
                commit: None,
            },
            PrReviewComment {
                path: "src/lib.rs".to_owned(),
                line: 99,
                start_line: None,
                side: PrCommentSide::Right,
                body: "Outside hunk".to_owned(),
                commit: None,
            },
        ];
        let (inline, folded) = partition_comments(&comments, Some(diff), None);
        assert_eq!(inline.len(), 2);
        assert_eq!(folded.len(), 1);
        assert_eq!(folded[0].line, 99);

        let body = append_folded_comments("Overall LGTM", &folded, None).0;
        assert!(body.contains("Overall LGTM"));
        assert!(body.contains("### Line comments"));
        assert!(body.contains("`src/lib.rs:99`"));
    }

    /// GitHub refuses a review body past 65,536 characters, and the review with it: a long
    /// summary is cut, and findings that do not fit are left out whole and counted.
    #[test]
    fn a_review_body_stays_under_github_s_limit() {
        let finding = |n: u64| PrReviewComment {
            path: "src/lib.rs".to_owned(),
            line: n,
            start_line: None,
            side: PrCommentSide::Right,
            body: "é".repeat(2_000),
            commit: None,
        };
        let findings: Vec<PrReviewComment> = (1..=40).map(finding).collect();
        let folded: Vec<&PrReviewComment> = findings.iter().collect();
        let body = append_folded_comments("Summary", &folded, None).0;
        let length = body.chars().count();
        assert!(length <= MAX_REVIEW_BODY, "{length}");
        assert!(body.starts_with("Summary\n\n### Line comments\n"));
        let kept = body.matches("- **`src/lib.rs:").count();
        assert!((25..40).contains(&kept), "{kept}");
        assert!(
            body.ends_with(&format!(
                "- ({} more comments did not fit in the review)\n",
                40 - kept
            )),
            "{}",
            &body[body.len() - 80..]
        );
        // A long summary, not cut, leaves room for fewer: 50,000 characters and 2,000 a finding.
        let summary = "s".repeat(50_000);
        let body = append_folded_comments(&summary, &folded, None).0;
        assert!(body.chars().count() <= MAX_REVIEW_BODY);
        assert_eq!(body.matches("- **`").count(), 4);
        assert!(body.ends_with("- (36 more comments did not fit in the review)\n"));
        // To the character: a finding that ends the body at the limit fits, one more does not.
        let sized = |body_length: usize| PrReviewComment {
            path: "src/lib.rs".to_owned(),
            line: 1,
            start_line: None,
            side: PrCommentSide::Right,
            body: "x".repeat(body_length),
            commit: None,
        };
        let fixed = "S\n\n### Line comments\n- **`src/lib.rs:1`**: \n".len();
        let exact = sized(MAX_REVIEW_BODY - fixed);
        let body = append_folded_comments("S", &[&exact], None).0;
        assert_eq!(body.chars().count(), MAX_REVIEW_BODY);
        assert!(!body.contains("did not fit"));
        let over = sized(MAX_REVIEW_BODY - fixed + 1);
        let body = append_folded_comments("S", &[&over], None).0;
        assert!(body.ends_with("- (1 more comment did not fit in the review)\n"));
        // Every finding that fits, and no note, when all do.
        let body = append_folded_comments("Summary", &folded[..3], None).0;
        assert_eq!(body.matches("- **`").count(), 3);
        assert!(!body.contains("did not fit"));

        let long = "x".repeat(MAX_REVIEW_BODY + 10);
        let body = append_folded_comments(&long, &folded[..1], None).0;
        assert!(body.chars().count() <= MAX_REVIEW_BODY);
        assert!(body.contains("the rest is cut"));
        assert!(
            body.ends_with("- (1 more comment did not fit in the review)\n"),
            "{body:.0}"
        );
        assert_eq!(append_folded_comments(" ok ", &[], None).0, "ok");
        assert_eq!(
            append_folded_comments(&long, &[], None).0.chars().count(),
            MAX_REVIEW_BODY - 1_000 + CUT_NOTE.len()
        );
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

    #[test]
    fn only_an_http_304_status_counts_as_not_modified() {
        assert!(says_not_modified("gh: HTTP 304"));
        assert!(says_not_modified(
            "gh: HTTP 304 (HTTP/2.0 304 Not Modified\nEtag: W/\"1\")"
        ));
        assert!(says_not_modified("HTTP/1.1 304 Not Modified"));
        assert!(!says_not_modified("gh: HTTP 502 (request id 3049A:12304)"));
        assert!(!says_not_modified("error connecting to api.github.com:304"));
        assert!(!says_not_modified("HTTP/2.0 200 OK (run 304)"));
    }

    /// `gh`'s side of these tests: a script that appends its arguments to `calls`, saves its
    /// standard input to `stdin-<key>`, and answers from `out-<key>`, `err-<key>` and
    /// `code-<key>`, where the key is its first two arguments with `/?=&` made `_`.
    struct FakeGh(crate::testing::TempDir);

    /// The search path the fake runs with: what its script calls.
    fn search() -> &'static OsStr {
        OsStr::new("/usr/bin:/bin")
    }

    const FAKE_GH: &str = r#"#!/bin/sh
dir=$(dirname "$0")
printf '%s\n' "$*" >> "$dir/calls"
key=$(printf '%s-%s' "$1" "$2" | tr '/?=&' '____')
cat > "$dir/stdin-$key"
if [ -f "$dir/err-$key" ]; then cat "$dir/err-$key" >&2; fi
if [ -f "$dir/out-$key" ]; then cat "$dir/out-$key"; fi
exit "$(cat "$dir/code-$key" 2>/dev/null || echo 0)"
"#;

    impl FakeGh {
        fn new(name: &str) -> Self {
            use std::os::unix::fs::PermissionsExt as _;
            let dir = crate::testing::TempDir::new(name);
            let program = dir.path().join("gh");
            std::fs::write(&program, FAKE_GH).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self(dir)
        }

        fn program(&self) -> std::path::PathBuf {
            self.0.path().join("gh")
        }

        fn dir(&self) -> &Path {
            self.0.path()
        }

        /// Answers the call keyed `key` with `out` on stdout, `err` on stderr, and `code`.
        fn answer(&self, key: &str, out: &str, err: &str, code: i32) {
            let file = |kind: &str| self.0.path().join(format!("{kind}-{key}"));
            std::fs::write(file("out"), out).unwrap();
            std::fs::write(file("err"), err).unwrap();
            std::fs::write(file("code"), code.to_string()).unwrap();
        }

        fn calls(&self) -> Vec<String> {
            std::fs::read_to_string(self.0.path().join("calls"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        fn stdin(&self, key: &str) -> String {
            std::fs::read_to_string(self.0.path().join(format!("stdin-{key}"))).unwrap()
        }
    }

    #[test]
    fn create_opens_a_draft_and_returns_the_pull_request_url() {
        let gh = FakeGh::new("gh-create");
        gh.answer(
            "pr-create",
            "Creating pull request\nhttps://github.com/o/r/pull/7\nhttps://docs.github.com/x\n",
            "",
            0,
        );
        let new = NewPullRequest {
            base: "trunk",
            head: "-feature",
            title: "--title-like",
            body: "the body\n",
        };
        let url = create(&gh.program(), gh.dir(), search(), &new).unwrap();
        assert_eq!(url, "https://github.com/o/r/pull/7");
        assert_eq!(
            gh.calls(),
            ["pr create --draft --base trunk --head -feature --title --title-like --body-file -"]
        );
        assert_eq!(gh.stdin("pr-create"), "the body\n");

        // One that exists already is the one: gh names it on stderr.
        gh.answer(
            "pr-create",
            "",
            "a pull request for branch \"x\" already exists:\nhttps://github.com/o/r/pull/3\n",
            1,
        );
        let url = create(&gh.program(), gh.dir(), search(), &new).unwrap();
        assert_eq!(url, "https://github.com/o/r/pull/3");

        gh.answer("pr-create", "done, no link\n", "", 0);
        let error = create(&gh.program(), gh.dir(), search(), &new).unwrap_err();
        assert!(error.to_string().contains("no pull request URL"), "{error}");
        gh.answer("pr-create", "", "gh: not logged in\n", 1);
        let error = create(&gh.program(), gh.dir(), search(), &new).unwrap_err();
        assert!(error.to_string().contains("not logged in"), "{error}");
    }

    #[test]
    fn state_reads_json_or_a_bare_word_and_refuses_one_it_does_not_know() {
        let gh = FakeGh::new("gh-state");
        let url = "https://github.com/o/r/pull/7";
        gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
        // A hand-edited record is not followed to another repository, nor read as a flag.
        for other in ["https://github.com/o/other/pull/7", "--repo=o/other"] {
            let refused = state(&gh.program(), gh.dir(), search(), other);
            assert!(matches!(refused, Err(Error::BadRequest(_))), "{refused:?}");
        }
        gh.answer("pr-view", r#"{"state":"MERGED","isDraft":false}"#, "", 0);
        let read = state(&gh.program(), gh.dir(), search(), url).unwrap();
        assert_eq!(read, (PullState::Merged, Some(false)));
        gh.answer("pr-view", "CLOSED\n", "", 0);
        let read = state(&gh.program(), gh.dir(), search(), url).unwrap();
        assert_eq!(read, (PullState::Closed, None));
        gh.answer("pr-view", "REOPENED\n", "", 0);
        assert!(state(&gh.program(), gh.dir(), search(), url).is_err());
        gh.answer("pr-view", "{not json", "", 0);
        assert!(state(&gh.program(), gh.dir(), search(), url).is_err());
        assert!(
            !gh.calls()
                .iter()
                .any(|call| call.starts_with("pr") && call.contains("other")),
            "{:?}",
            gh.calls()
        );
        assert!(
            gh.calls()
                .contains(&"pr view 7 --json state,isDraft".to_owned())
        );
    }

    #[test]
    fn create_issue_hydrates_from_view_and_falls_back_to_what_was_sent() {
        let gh = FakeGh::new("gh-issue");
        gh.answer("issue-create", "https://github.com/o/r/issues/42\n", "", 0);
        gh.answer(
            "issue-view",
            r#"{"number":42,"title":"T","body":"B","url":"https://github.com/o/r/issues/42",
                "labels":[{"name":"bug"}],"assignees":[{"login":"ann"}],
                "author":{"login":"bo"},"createdAt":"c","updatedAt":"u"}"#,
            "",
            0,
        );
        let labels = vec![" bug ".to_owned(), "  ".to_owned()];
        let new = NewIssue {
            title: "T",
            body: "B",
            labels: &labels,
        };
        let issue = create_issue(&gh.program(), gh.dir(), search(), &new).unwrap();
        assert_eq!((issue.number, issue.author.as_str()), (42, "bo"));
        assert_eq!(issue.assignees, ["ann"]);
        assert_eq!(
            gh.calls()[0],
            "issue create --title T --body-file - --label bug"
        );

        gh.answer("issue-view", "", "gh: HTTP 502\n", 1);
        let issue = create_issue(&gh.program(), gh.dir(), search(), &new).unwrap();
        assert_eq!(
            (issue.number, issue.labels.as_slice()),
            (42, ["bug".to_owned()].as_slice())
        );
        assert_eq!(issue.author, "");

        gh.answer("issue-create", "https://github.com/o/r/issues/x\n", "", 0);
        assert!(create_issue(&gh.program(), gh.dir(), search(), &new).is_err());
    }

    #[test]
    fn list_prs_reads_checks_and_list_issues_refuses_what_is_not_json() {
        let gh = FakeGh::new("gh-lists");
        gh.answer(
            "pr-list",
            r#"[{"number":5,"title":"P","url":"u","headRefName":"h","headRefOid":"abc",
                 "isDraft":true,"additions":3,
                 "statusCheckRollup":[
                   {"name":"build","status":"COMPLETED","conclusion":"SUCCESS"},
                   {"context":"lint","state":"PENDING","targetUrl":"t"}]},
                {"title":"no number"}]"#,
            "",
            0,
        );
        let prs = list_prs(&gh.program(), gh.dir(), search()).unwrap();
        assert_eq!(prs.len(), 1);
        assert_eq!(
            (
                prs[0].checks_state.as_str(),
                prs[0].is_draft,
                prs[0].additions
            ),
            ("pending", true, 3)
        );
        assert_eq!(prs[0].checks[1].name, "lint");
        assert_eq!(prs[0].checks[1].details_url, "t");

        gh.answer("issue-list", "<html>", "", 0);
        let error = list_issues(&gh.program(), gh.dir(), search()).unwrap_err();
        assert!(error.to_string().contains("invalid JSON"), "{error}");
        gh.answer("issue-list", "[]", "", 0);
        let none = list_issues(&gh.program(), gh.dir(), search()).unwrap();
        assert_eq!(none, []);
    }

    #[test]
    fn a_pull_request_of_a_renamed_repository_is_still_its_own() {
        let gh = FakeGh::new("gh-renamed");
        gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
        // A pull request opened before its repository was renamed or moved still names the
        // old repository; GitHub's answer for the old name is what decides.
        gh.answer("api-repos_old_r", "https://github.com/o/r\n", "", 0);
        gh.answer(
            "api-repos_o_elsewhere",
            "https://github.com/o/other\n",
            "",
            0,
        );
        let moved = "https://github.com/old/r/pull/12";
        pr_merge(
            &gh.program(),
            gh.dir(),
            search(),
            &PrMerge {
                url: moved,
                method: MergeMethod::Rebase,
                head: Some(" "),
            },
        )
        .unwrap();
        // A blank head is no head to match.
        assert!(
            gh.calls().last().unwrap().ends_with("--rebase"),
            "{:?}",
            gh.calls()
        );
        assert!(
            gh.calls()
                .contains(&"api repos/old/r --hostname github.com --jq .html_url".to_owned())
        );
        // An answer that is not a repository's address is no answer.
        for answer in [
            "https://github.com/o/r/x\n",
            "https://github.com//r\n",
            "https://github.com/o/\n",
        ] {
            gh.answer("api-repos_old_r", answer, "", 0);
            let refused = pr_merge(
                &gh.program(),
                gh.dir(),
                search(),
                &PrMerge {
                    url: moved,
                    method: MergeMethod::Rebase,
                    head: None,
                },
            );
            assert!(
                matches!(refused, Err(Error::BadRequest(_))),
                "{answer}: {refused:?}"
            );
        }
        let other = "https://github.com/o/elsewhere/pull/12";
        let refused = pr_merge(
            &gh.program(),
            gh.dir(),
            search(),
            &PrMerge {
                url: other,
                method: MergeMethod::Rebase,
                head: None,
            },
        );
        assert!(matches!(refused, Err(Error::BadRequest(_))), "{refused:?}");
        // A name that could be read as a flag or a path is never asked about.
        let calls = gh.calls().len();
        let odd = "https://github.com/-x/r/pull/12";
        let refused = pr_merge(
            &gh.program(),
            gh.dir(),
            search(),
            &PrMerge {
                url: odd,
                method: MergeMethod::Rebase,
                head: None,
            },
        );
        assert!(matches!(refused, Err(Error::BadRequest(_))), "{refused:?}");
        assert_eq!(gh.calls().len(), calls + 1, "only the repository view ran");
    }

    #[test]
    fn ready_merge_and_checks_take_only_a_number_or_a_pull_request_url() {
        let gh = FakeGh::new("gh-targets");
        for bad in [
            "-R",
            "--admin",
            "0",
            "abc",
            "https://github.com/o/r/issues/1",
            "",
        ] {
            assert!(
                matches!(
                    pr_ready(&gh.program(), gh.dir(), search(), bad),
                    Err(Error::BadRequest(_))
                ),
                "{bad:?}"
            );
        }
        assert!(gh.calls().is_empty(), "nothing reached gh");
        pr_ready(&gh.program(), gh.dir(), search(), " 12 ").unwrap();
        gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
        // Another repository's pull request, or a URL that names none, is refused.
        for other in [
            "https://github.com/o/other/pull/12",
            "https://ghe.example.com/o/r/pull/12",
            "https://github.com/o/r/pull/x",
            "https://github.com/o/r/pull/0",
        ] {
            let refused = pr_merge(
                &gh.program(),
                gh.dir(),
                search(),
                &PrMerge {
                    url: other,
                    method: MergeMethod::Rebase,
                    head: None,
                },
            );
            assert!(
                matches!(refused, Err(Error::BadRequest(_))),
                "{other}: {refused:?}"
            );
        }
        let url = "https://github.com/O/R/pull/12/files";
        pr_merge(
            &gh.program(),
            gh.dir(),
            search(),
            &PrMerge {
                url,
                method: MergeMethod::Rebase,
                head: Some("abc123"),
            },
        )
        .unwrap();
        assert!(
            gh.calls()
                .last()
                .unwrap()
                .ends_with("--rebase --match-head-commit abc123"),
            "{:?}",
            gh.calls()
        );
        gh.answer(
            "pr-view",
            r#"{"statusCheckRollup":[{"name":"ci","conclusion":"FAILURE",
                "detailsUrl":"https://github.com/o/r/actions/runs/99/job/1"}]}"#,
            "",
            0,
        );
        let checks = pr_checks(&gh.program(), gh.dir(), search(), "12").unwrap();
        assert!(checks[0].is_failing());
        assert_eq!(
            extract_actions_run_id(&checks[0].details_url).as_deref(),
            Some("99")
        );
        assert_eq!(
            gh.calls(),
            [
                "pr ready 12",
                // Asked of the two that name a repository, and of the one taken; another
                // repository on the same host is asked about in case it was renamed.
                "repo view --json url --jq .url",
                "api repos/o/other --hostname github.com --jq .html_url",
                "repo view --json url --jq .url",
                "repo view --json url --jq .url",
                "pr merge 12 --rebase --match-head-commit abc123",
                "pr view 12 --json statusCheckRollup",
            ]
        );
    }

    #[test]
    fn run_failed_log_keeps_the_tail_on_a_character_boundary() {
        let gh = FakeGh::new("gh-log");
        assert!(matches!(
            run_failed_log(&gh.program(), gh.dir(), search(), "12a"),
            Err(Error::BadRequest(_))
        ));
        gh.answer("run-view", "short log\n", "", 0);
        let log = run_failed_log(&gh.program(), gh.dir(), search(), "7").unwrap();
        assert_eq!(log, "short log\n");
        let long = format!("{}the error at the end\n", "é".repeat(MAX_CHECK_LOG_BYTES));
        gh.answer("run-view", &long, "", 0);
        let log = run_failed_log(&gh.program(), gh.dir(), search(), "7").unwrap();
        assert!(
            log.starts_with("... (log truncated) ...\n"),
            "{}",
            &log[..40]
        );
        assert!(log.ends_with("the error at the end\n"));
        assert!(log.len() <= MAX_CHECK_LOG_BYTES + 30);

        // Past what any `gh` output may hold, the end is still there.
        let size = usize::try_from(MAX_GH_OUTPUT).unwrap() * 2 + 7;
        let huge = format!("{}the error at the end\n", "a".repeat(size));
        gh.answer("run-view", &huge, "", 0);
        let log = run_failed_log(&gh.program(), gh.dir(), search(), "7").unwrap();
        assert!(log.starts_with("... (log truncated) ...\n"));
        assert!(log.ends_with("aaathe error at the end\n"));
    }

    #[test]
    fn a_tail_read_keeps_the_last_bytes_and_says_whether_there_were_more() {
        /// Answers each read with the next of its results, then the end.
        struct Reads(Vec<io::Result<Vec<u8>>>);
        impl Read for Reads {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.0.is_empty() {
                    return Ok(0);
                }
                let bytes = self.0.remove(0)?;
                buf[..bytes.len()].copy_from_slice(&bytes);
                Ok(bytes.len())
            }
        }
        /// The last `max` bytes of `pipe`, read to its end, and whether there were more.
        fn read_tail(pipe: &mut impl Read, max: usize) -> (Vec<u8>, bool) {
            let held = Mutex::default();
            read_into(pipe, &held, Keep::Tail, max);
            lock(&held).take(max)
        }
        let (short, more) = read_tail(&mut &b"abc"[..], 10);
        assert_eq!((short.as_slice(), more), (&b"abc"[..], false));
        let (exact, more) = read_tail(&mut &b"0123456789"[..], 10);
        assert_eq!((exact.as_slice(), more), (&b"0123456789"[..], false));
        let (tail, more) = read_tail(&mut &b"0123456789abc"[..], 10);
        assert_eq!((tail.as_slice(), more), (&b"3456789abc"[..], true));

        // Read seven bytes at a time, 700 in all: the front is let go as it reads, so no more
        // than twice the tail and a read is ever held.
        let mut sevens = Reads((0..100u8).map(|n| Ok(vec![n; 7])).collect());
        let (tail, more) = read_tail(&mut sevens, 10);
        assert_eq!(tail, [[98; 3].as_slice(), &[99; 7]].concat());
        assert!(more);
        assert!(tail.capacity() < 100, "{}", tail.capacity());

        // An interrupted read is asked again; any other error ends the output there.
        let mut reads = Reads(vec![
            Err(io::ErrorKind::Interrupted.into()),
            Ok(b"ab".to_vec()),
            Err(io::ErrorKind::BrokenPipe.into()),
            Ok(b"cd".to_vec()),
        ]);
        assert_eq!(read_tail(&mut reads, 10), (b"ab".to_vec(), false));
    }

    #[test]
    fn a_pipe_held_open_after_gh_exits_does_not_turn_its_answer_into_a_timeout() {
        use std::os::unix::fs::PermissionsExt as _;
        // A `gh` that leaves a process running with its standard output and error: the pipes
        // do not end when it exits, as when another process inherited them.
        let dir = crate::testing::TempDir::new("gh-held-pipe");
        let program = dir.path().join("gh");
        std::fs::write(&program, "#!/bin/sh\nsleep 20 &\necho said\nexit \"$1\"\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

        let started = Instant::now();
        let said = run(&program, dir.path(), search(), &["0", "x"], None).unwrap();
        assert_eq!(said, "said\n");
        let error = run(&program, dir.path(), search(), &["3", "x"], None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("said"), "{error}");
        assert!(
            started.elapsed() < GH_TIMEOUT / 2,
            "answered after the grace, not the timeout: {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_label_is_one_field_of_csv_as_gh_reads_it() {
        assert_eq!(csv_field("bug"), "bug");
        assert_eq!(csv_field("needs triage, ui"), "\"needs triage, ui\"");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
    }

    #[test]
    fn run_reports_gh_s_words_and_refuses_output_past_its_limit() {
        let gh = FakeGh::new("gh-run");
        gh.answer("api-user", "", "", 3);
        let error = run(&gh.program(), gh.dir(), search(), &["api", "user"], None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("exited with status"), "{error}");
        gh.answer("api-user", "out words", "err words", 1);
        let error = run(&gh.program(), gh.dir(), search(), &["api", "user"], None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("err words (out words)"), "{error}");
        // Pages of JSON before a failure are no message: only their end is kept.
        let pages = format!("{}the end", "[{}],".repeat(4000));
        gh.answer("api-user", &pages, "HTTP 502", 1);
        let error = run(&gh.program(), gh.dir(), search(), &["api", "user"], None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("HTTP 502 (…"), "{error}");
        assert!(error.ends_with("the end)"), "{error}");
        assert!(
            (4096..4096 + 200).contains(&error.len()),
            "the last 4 KiB: {}",
            error.len()
        );
        assert_eq!(
            current_user(&gh.program(), gh.dir(), search(), "h.io"),
            None
        );
        gh.answer("api-user", "two words\n", "", 0);
        assert_eq!(
            current_user(&gh.program(), gh.dir(), search(), "h.io"),
            None
        );
        gh.answer("api-user", "octocat\n", "", 0);
        assert_eq!(
            current_user(&gh.program(), gh.dir(), search(), "h.io").as_deref(),
            Some("octocat")
        );
        assert_eq!(
            gh.calls().last().unwrap(),
            "api user --hostname h.io --jq .login"
        );

        let size = usize::try_from(MAX_GH_OUTPUT).unwrap() + 1;
        gh.answer("api-user", &"a".repeat(size), "", 0);
        let error = run(&gh.program(), gh.dir(), search(), &["api", "user"], None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("more than 16 MiB"), "{error}");
        // Failing as well, it says why, and not with all it printed.
        gh.answer("api-user", &"a".repeat(size), "HTTP 502", 1);
        let error = run(&gh.program(), gh.dir(), search(), &["api", "user"], None)
            .unwrap_err()
            .to_string();
        assert!(error.contains("HTTP 502"), "{error}");
        assert!(error.len() < 200, "{}", error.len());

        let missing = gh.dir().join("no-such-gh");
        assert!(run(&missing, gh.dir(), search(), &["api"], None).is_err());
    }

    #[test]
    fn the_events_check_sends_the_etag_and_reads_a_304_from_either_stream() {
        let gh = FakeGh::new("gh-etag");
        let key = "api--i";
        gh.answer(key, "HTTP/2.0 200 OK\nEtag: W/\"2\"\n\n[]", "", 0);
        let check = |etag| check_repo_events_etag(&gh.program(), gh.dir(), search(), "h.io", etag);
        assert_eq!(check(None), EtagCheck::Changed(Some("W/\"2\"".to_owned())));
        gh.answer(key, "HTTP/2.0 304 Not Modified\n\n", "gh: HTTP 304\n", 1);
        assert_eq!(check(Some("W/\"2\"")), EtagCheck::Unchanged);
        gh.answer(key, "", "gh: HTTP 502 (id 304)\n", 1);
        assert_eq!(check(Some(" ")), EtagCheck::Changed(None));
        let call = "api -i repos/{owner}/{repo}/events?per_page=1 --hostname h.io";
        assert_eq!(
            gh.calls(),
            [
                call.to_owned(),
                format!("{call} -H If-None-Match: W/\"2\""),
                call.to_owned(),
            ]
        );
    }

    fn comment(path: &str, line: u64, body: &str) -> PrReviewComment {
        PrReviewComment {
            path: path.to_owned(),
            line,
            start_line: None,
            side: PrCommentSide::Right,
            body: body.to_owned(),
            commit: None,
        }
    }

    const ONE_HUNK: &str = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,3 @@\n a\n+b\n c\n";

    #[test]
    fn a_review_posts_inline_what_the_diff_holds_and_folds_the_rest() {
        let gh = FakeGh::new("gh-review");
        gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
        gh.answer("api-repos_o_r_pulls_9_reviews", "{}", "", 0);
        let comments = [
            comment("src/a.rs", 2, "inline"),
            comment("src/a.rs", 40, "far"),
        ];
        let review = PrReviewSubmission {
            number: 9,
            verdict: PrReviewVerdict::RequestChanges,
            body: "Summary",
            comments: &comments,
            commit_id: Some("abc"),
            diff: Some(ONE_HUNK),
        };
        let outcome = submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
        assert_eq!(
            outcome,
            PrReviewOutcome {
                inline_posted: 1,
                folded_into_body: 1,
                left_out: Vec::new(),
                not_recorded: None,
            }
        );
        let sent: Value = serde_json::from_str(&gh.stdin("api-repos_o_r_pulls_9_reviews")).unwrap();
        assert_eq!(sent["event"], "REQUEST_CHANGES");
        assert_eq!(sent["commit_id"], "abc");
        assert_eq!(sent["comments"].as_array().unwrap().len(), 1);
        assert!(sent["body"].as_str().unwrap().contains("far"));

        // A comment with nothing to say beyond its inline ones still carries a body, which
        // GitHub requires of it.
        let only_inline = [comment("src/a.rs", 2, "inline")];
        let bare = PrReviewSubmission {
            verdict: PrReviewVerdict::Comment,
            body: " ",
            comments: &only_inline,
            ..review
        };
        submit_pr_review(&gh.program(), gh.dir(), search(), &bare).unwrap();
        let sent: Value = serde_json::from_str(&gh.stdin("api-repos_o_r_pulls_9_reviews")).unwrap();
        assert_eq!(sent["body"], "Reviewed via Postil.");

        // GitHub refuses an inline line: everything goes into the body instead.
        gh.answer(
            "api-repos_o_r_pulls_9_reviews",
            "",
            "gh: Unprocessable Entity (HTTP 422)\n",
            1,
        );
        let outcome = submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
        assert_eq!(outcome.folded_into_body, 2);
        let body = gh.stdin("pr-review");
        assert!(body.contains("inline") && body.contains("far"), "{body}");
        // Posted on the head, which may have moved: each line names the commit it is on.
        assert!(body.contains("`src/a.rs:2`** (on abc): inline"), "{body}");
        assert!(
            gh.calls()
                .last()
                .unwrap()
                .starts_with("pr review 9 --request-changes")
        );

        // Any other failure is the engineer's to see.
        gh.answer("api-repos_o_r_pulls_9_reviews", "", "gh: HTTP 500\n", 1);
        assert!(submit_pr_review(&gh.program(), gh.dir(), search(), &review).is_err());

        let bad = [comment("src/a.rs", 0, "x")];
        let review = PrReviewSubmission {
            comments: &bad,
            ..review
        };
        assert!(matches!(
            submit_pr_review(&gh.program(), gh.dir(), search(), &review),
            Err(Error::BadRequest(_))
        ));
    }

    #[test]
    fn a_review_whose_body_has_no_room_tells_which_comments_were_left_out() {
        let gh = FakeGh::new("gh-review-left-out");
        gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
        gh.answer("api-repos_o_r_pulls_9_reviews", "{}", "", 0);
        let long = "x".repeat(MAX_REVIEW_BODY);
        // The first is on the diff; the 40 after it are not, and only some fit in the room
        // the cut body keeps.
        let comments: Vec<PrReviewComment> = std::iter::once(comment("src/a.rs", 2, "inline"))
            .chain((0..40).map(|n| comment("src/a.rs", 40 + n, &"w".repeat(100))))
            .collect();
        let review = PrReviewSubmission {
            number: 9,
            verdict: PrReviewVerdict::Comment,
            body: &long,
            comments: &comments,
            commit_id: Some("abc"),
            diff: Some(ONE_HUNK),
        };
        let posted = submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
        let left = posted.left_out.len();
        assert!(left > 0 && left < 40, "{posted:?}");
        assert_eq!(posted.inline_posted, 1);
        assert_eq!(posted.folded_into_body, 40 - left);
        assert_eq!(posted.left_out, (41 - left..41).collect::<Vec<_>>());

        // With none inline, the review is a body alone, and says the same.
        let folded_only = PrReviewSubmission {
            comments: &comments[1..],
            ..review
        };
        let posted = submit_pr_review(&gh.program(), gh.dir(), search(), &folded_only).unwrap();
        assert_eq!(posted.inline_posted, 0);
        assert_eq!(posted.folded_into_body, 40 - left);
        assert_eq!(posted.left_out, (40 - left..40).collect::<Vec<_>>());

        // GitHub refuses the inline one: all go in the body, as many as fit.
        gh.answer(
            "api-repos_o_r_pulls_9_reviews",
            "",
            "gh: Unprocessable Entity (HTTP 422)\n",
            1,
        );
        let posted = submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
        let left = posted.left_out.len();
        assert_eq!(posted.inline_posted, 0);
        assert_eq!(posted.folded_into_body, 41 - left);
        assert_eq!(posted.left_out, (41 - left..41).collect::<Vec<_>>());
    }

    #[test]
    fn a_review_a_timed_out_post_left_is_only_a_new_one_with_its_author_verdict_and_body() {
        let gh = FakeGh::new("gh-review-landed");
        gh.answer("repo-view", "https://ghe.example.com/o/r\n", "", 0);
        gh.answer("api-user", "ann\n", "", 0);
        let old = r#"{"id":1,"user":{"login":"ann"},"state":"APPROVED","body":"LGTM"}"#;
        gh.answer("api---paginate", &format!("[{old}]"), "", 0);
        let landing = Landing::before(&gh.program(), gh.dir(), search(), None, 9).unwrap();
        assert_eq!(
            gh.calls(),
            [
                "repo view --json url --jq .url",
                "api --paginate repos/o/r/pulls/9/reviews?per_page=100 --hostname ghe.example.com"
            ]
        );
        let landed = |verdict, body: &str| landing.landed(verdict, body, Duration::ZERO);
        // The review that was there before is not the post's, however alike.
        assert!(!landed(PrReviewVerdict::Approve, "LGTM"));
        gh.answer(
            "api---paginate",
            &format!(
                r#"[{old},{{"id":2,"user":{{"login":"bob"}},"state":"APPROVED","body":"LGTM"}}]
                   [{{"id":3,"user":{{"login":"ann"}},"state":"COMMENTED","body":" LGTM\n"}}]"#
            ),
            "",
            0,
        );
        assert!(
            !landed(PrReviewVerdict::Approve, "LGTM"),
            "another's, or another verdict"
        );
        assert!(landed(PrReviewVerdict::Comment, "LGTM"));
        assert!(!landed(PrReviewVerdict::Comment, "Other"));
        // A post that timed out stands as posted only once its review is found.
        let timeout = || {
            Err(Error::GitHub {
                command: "gh".to_owned(),
                message: "timed out after 45 s".to_owned(),
            })
        };
        let comment = PrReviewVerdict::Comment;
        assert!(settle(timeout(), Some(&landing), comment, "LGTM").is_ok());
        assert!(settle(timeout(), Some(&landing), comment, "Other").is_err());
        assert!(settle(timeout(), None, comment, "LGTM").is_err());
        let refused = Err(Error::GitHub {
            command: "gh".to_owned(),
            message: "HTTP 502".to_owned(),
        });
        assert!(settle(refused, Some(&landing), comment, "LGTM").is_err());
        gh.answer("api---paginate", "", "gh: HTTP 502\n", 1);
        assert!(
            !landed(PrReviewVerdict::Comment, "LGTM"),
            "the reviews could not be read"
        );

        gh.answer("api---paginate", &format!("[{old}]"), "", 0);
        gh.answer("api-user", "", "", 1);
        assert!(
            !landed(PrReviewVerdict::Approve, "LGTM"),
            "who posts could not be read"
        );

        // What it needs, not read: no landing to check against. Who posts is not asked first.
        gh.answer("api---paginate", "", "gh: HTTP 502\n", 1);
        assert!(Landing::before(&gh.program(), gh.dir(), search(), None, 9).is_none());
        gh.answer("api---paginate", "[]", "", 0);
        assert!(Landing::before(&gh.program(), gh.dir(), search(), None, 9).is_some());
        gh.answer("repo-view", "", "", 1);
        assert!(Landing::before(&gh.program(), gh.dir(), search(), None, 9).is_none());

        assert!(timed_out(&Error::GitHub {
            command: "gh".to_owned(),
            message: format!("timed out after {} s", GH_TIMEOUT.as_secs()),
        }));
        assert!(!timed_out(&Error::GitHub {
            command: "gh".to_owned(),
            message: "HTTP 502: timed out after 10 s upstream".to_owned(),
        }));
    }

    #[test]
    fn a_review_with_no_inline_comment_and_no_body_says_what_it_did() {
        let gh = FakeGh::new("gh-review-body");
        let review = PrReviewSubmission {
            number: 3,
            verdict: PrReviewVerdict::Approve,
            body: "  ",
            comments: &[],
            commit_id: None,
            diff: None,
        };
        let outcome = submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
        assert_eq!(outcome.inline_posted, 0);
        assert_eq!(gh.stdin("pr-review"), "Approved via Postil.");
        // With no repository to read the reviews of first, a post that times out fails as it is.
        // Only the post and the reviews' read are asserted: a machine under load can fail to start
        // the fake for the repository's read, which leaves it out of the calls the same way.
        let calls = gh.calls();
        assert_eq!(calls.last().unwrap(), "pr review 3 --approve --body-file -");
        assert!(
            calls.iter().all(|call| !call.starts_with("api")),
            "{calls:?}"
        );
    }

    #[test]
    fn pr_detail_gathers_the_view_the_diff_and_every_page_of_comments() {
        let gh = FakeGh::new("gh-detail");
        gh.answer(
            "pr-view",
            r#"{"number":9,"title":"T","state":"OPEN","isDraft":true,"headRefOid":"abc",
                "comments":[{"body":"talk","author":{"login":"ann"}},{"body":"  "}],
                "reviews":[{"id":"R1","body":"looks off","submittedAt":"s"}],
                "statusCheckRollup":[]}"#,
            "",
            0,
        );
        gh.answer("pr-diff", ONE_HUNK, "", 0);
        gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
        gh.answer(
            "api---paginate",
            r#"[{"id":1,"body":"one","path":"src/a.rs","line":2,"original_line":2,"side":"LEFT","user":{"login":"x"}}]
               [{"id":2,"body":"two","original_line":5},{"id":3,"body":""}]"#,
            "",
            0,
        );
        let detail = pr_detail(&gh.program(), gh.dir(), search(), 9, None).unwrap();
        assert_eq!((detail.title.as_str(), detail.is_draft), ("T", true));
        assert_eq!(detail.diff, ONE_HUNK);
        let ids: Vec<&str> = detail.comments.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["rc-1", "rc-2", "ic-0", "R1"]);
        assert_eq!(detail.comments[1].line, Some(5));
        // On code changed since: GitHub gives its line in an older version only.
        assert!(detail.comments[1].outdated);
        assert!(!detail.comments[0].outdated);
        // On a line the change removes: its line is in the file before it.
        assert!(detail.comments[0].before);
        assert!(!detail.comments[1].before);

        assert_eq!(detail.comments_error, None);

        // The inline comments not read: the diff is still shown, and the detail says why they
        // are missing, not a list that reads as having none.
        gh.answer("api---paginate", "", "gh: HTTP 502\n", 1);
        let detail = pr_detail(&gh.program(), gh.dir(), search(), 9, None).unwrap();
        assert_ne!(detail.diff, "");
        assert!(detail.comments.iter().all(|c| !c.is_review_comment));
        assert!(detail.comments_error.unwrap().contains("502"));
        assert!(pr_comments(&gh.program(), gh.dir(), search(), 9).is_err());
        // Nor a list that a page GitHub sent as an error cut short.
        gh.answer(
            "api---paginate",
            r#"[{"id":1,"body":"one"}] {"message":"API rate limit exceeded"}"#,
            "",
            0,
        );
        assert!(pr_comments(&gh.program(), gh.dir(), search(), 9).is_err());
        gh.answer("api---paginate", "[]", "", 0);
        gh.answer("pr-view", "not json", "", 0);
        assert!(pr_comments(&gh.program(), gh.dir(), search(), 9).is_err());
        gh.answer(
            "pr-view",
            r#"{"comments":[{"body":"talk"}],"reviews":[]}"#,
            "",
            0,
        );
        assert_eq!(
            pr_comments(&gh.program(), gh.dir(), search(), 9)
                .unwrap()
                .len(),
            1
        );

        gh.answer("pr-diff", "", "gh: HTTP 406\n", 1);
        assert!(pr_detail(&gh.program(), gh.dir(), search(), 9, None).is_err());
        // The diff a review read is not asked for again: GitHub's refusal does not matter.
        let detail = pr_detail(
            &gh.program(),
            gh.dir(),
            search(),
            9,
            Some(ONE_HUNK.to_owned()),
        );
        assert_eq!(detail.unwrap().diff, ONE_HUNK);
    }

    #[test]
    fn a_repository_is_resolved_with_its_host_and_only_from_a_whole_address() {
        let gh = FakeGh::new("gh-resolve");
        for (url, want) in [
            ("https://github.com/o/r\n", Some(("github.com", "o/r"))),
            (
                "https://ghe.example.com/team/tool",
                Some(("ghe.example.com", "team/tool")),
            ),
            ("http://ghe.local:8080/o/r", Some(("ghe.local:8080", "o/r"))),
            ("o/r", None),
            ("https://github.com/o", None),
            ("https://github.com/o/r/extra", None),
            ("https://github.com//r", None),
            ("https:///o/r", None),
            ("https://-x/o/r", None),
            ("", None),
        ] {
            gh.answer("repo-view", url, "", 0);
            let got = resolve_repo(&gh.program(), gh.dir(), search()).ok();
            let want = want.map(|(host, slug)| GhRepo {
                host: host.to_owned(),
                slug: slug.to_owned(),
            });
            assert_eq!(got, want, "{url:?}");
        }
        gh.answer("repo-view", "", "no repo", 1);
        assert!(resolve_repo(&gh.program(), gh.dir(), search()).is_err());
        assert_eq!(gh.calls().last().unwrap(), "repo view --json url --jq .url");
    }

    #[test]
    fn an_enterprise_repository_s_review_and_comments_go_to_its_host() {
        let gh = FakeGh::new("gh-review-host");
        gh.answer("repo-view", "https://ghe.example.com/o/r\n", "", 0);
        gh.answer("api-repos_o_r_pulls_9_reviews", "{}", "", 0);
        gh.answer("api---paginate", "[]", "", 0);
        let comments = [comment("src/a.rs", 2, "inline")];
        let review = PrReviewSubmission {
            number: 9,
            verdict: PrReviewVerdict::Comment,
            body: "Summary",
            comments: &comments,
            commit_id: None,
            diff: Some(ONE_HUNK),
        };
        submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
        assert_eq!(
            fetch_inline_pr_comments(&gh.program(), gh.dir(), search(), 9).unwrap(),
            []
        );
        let api: Vec<String> = gh
            .calls()
            .into_iter()
            .filter(|call| call.starts_with("api"))
            .collect();
        assert_eq!(
            api,
            [
                "api --paginate repos/o/r/pulls/9/reviews?per_page=100 --hostname ghe.example.com",
                "api repos/o/r/pulls/9/reviews --hostname ghe.example.com --method POST --input -",
                "api --paginate repos/o/r/pulls/9/comments?per_page=100 --hostname ghe.example.com",
            ]
        );
    }

    #[test]
    fn json_pages_joins_pages_and_refuses_a_list_with_a_page_that_is_not_an_array() {
        assert_eq!(json_pages("[1,2]\n[3]").map(|items| items.len()), Some(3));
        assert_eq!(json_pages(""), Some(Vec::new()));
        assert_eq!(json_pages("[1] {\"message\":\"x\"} [2]"), None);
        assert_eq!(json_pages("[1] [2"), None);
        assert_eq!(json_pages("not json"), None);
    }

    #[test]
    fn remote_url_host_parses_https_ssh_scp_and_ipv6_urls() {
        assert_eq!(
            remote_url_host("https://github.com/org/repo.git"),
            Some("github.com")
        );
        assert_eq!(
            remote_url_host("ssh://git@ghe.example.com:2222/org/repo.git"),
            Some("ghe.example.com")
        );
        assert_eq!(
            remote_url_host("git@github.com:org/repo.git"),
            Some("github.com")
        );
        assert_eq!(
            remote_url_host("https://[::1]:8443/org/repo.git"),
            Some("[::1]")
        );
        assert_eq!(remote_url_host("git@[::1]:org/repo.git"), Some("[::1]"));
        assert_eq!(remote_url_host("/local/path/repo"), None);
        assert_eq!(remote_url_host("/Users/a@corp/repo"), None);
    }
}
