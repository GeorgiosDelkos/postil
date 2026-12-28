//! Pull requests on GitHub, through GitHub's `gh` command (docs/design.md, "Ending a thread").
//! `gh` keeps the engineer's sign-in, finds the repository from the checkout's remotes, and
//! knows GitHub Enterprise hosts; Postil holds no token of its own.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::child::{self, Keep};
use crate::error::{Error, Result, error_chain};
use crate::thread::PullState;

/// Hard bound on any `gh` CLI subprocess so stalled network calls cannot wedge worker threads.
const GH_TIMEOUT: Duration = Duration::from_secs(45);
/// Maximum bytes read from `gh` stdout/stderr.
const MAX_GH_OUTPUT: usize = 16 * 1024 * 1024;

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

/// A repository to make on GitHub with [`create_repo`].
#[derive(Debug)]
pub(crate) struct NewRepo<'a> {
    /// `NAME`, on the signed-in account, or `OWNER/NAME`.
    pub(crate) name: &'a str,
    /// Whether anyone may read it.
    pub(crate) public: bool,
}

/// Makes `new` on GitHub, empty, and sets it as the `origin` of the repository at `dir`, which
/// has none: its main checkout, as `gh` takes no linked worktree. Returns its URL, when `gh`
/// printed one. Pushing is the caller's: a push that fails must not read as a repository that
/// was not made.
///
/// # Errors
///
/// [`Error::BadRequest`] for a name GitHub would change or `gh` would read as a flag, and
/// [`Error::GitHub`] with `gh`'s message: not signed in, or a name taken already.
pub(crate) fn create_repo(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    new: &NewRepo<'_>,
) -> Result<Option<String>> {
    if !is_repo_name(new.name) {
        return Err(Error::BadRequest(format!(
            "{:?} is no repository name: use letters, digits, \"-\", \"_\" and \".\", with \
             \"owner/\" before it for an organization",
            new.name
        )));
    }

    let visibility = if new.public { "--public" } else { "--private" };
    let args = [
        "repo", "create", new.name, visibility, "--source", ".", "--remote", "origin",
    ];
    let printed =
        run(program, dir, search_path, &args, None).map_err(|error| maybe_made(error, new.name))?;

    Ok(last_url_line(&printed, "/"))
}

/// `error` of `gh repo create`, which says so when the repository `name` may be there all the
/// same: ended by the time limit, `gh` may have been past the making.
fn maybe_made(error: Error, name: &str) -> Error {
    match error {
        Error::GitHub { command, message } if message.starts_with("timed out") => Error::GitHub {
            command,
            message: format!(
                "{message}. GitHub may have made {name} all the same: look there before you try \
                 again"
            ),
        },
        error => error,
    }
}

/// Whether `name` is `NAME` or `OWNER/NAME` as GitHub keeps them, each part starting with no
/// `-`: it is an argument of `gh`.
fn is_repo_name(name: &str) -> bool {
    let is_part = |part: &str| {
        !matches!(part, "" | "." | "..")
            && !part.starts_with('-')
            && part
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };

    name.split('/').count() <= 2 && name.split('/').all(is_part)
}

/// The last line of `text` that is a pull request's URL: `https://` and `/pull/`. Only such a
/// line is kept, since the page opens it in the browser.
fn pull_request_url(text: &str) -> Option<String> {
    last_url_line(text, "/pull/")
}

/// The last line of `text` that starts with a web address (`https://`) holding `part`, taking
/// only the URL token (so combined stderr+stdout suffixes like ` (Creating draft PR...)` are
/// never appended to the stored PR URL).
fn last_url_line(text: &str, part: &str) -> Option<String> {
    text.lines()
        .rev()
        .map(str::trim)
        .filter_map(|line| line.split_whitespace().next())
        .map(|token| token.trim_end_matches([')', ',', ';']))
        .find(|token| token.starts_with("https://") && token.contains(part))
        .map(str::to_owned)
}

/// What GitHub says of a pull request ([`state`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PullRead {
    pub(crate) state: PullState,
    pub(crate) is_draft: Option<bool>,
    /// The commit its branch ends at, or ended at when it was merged or closed.
    pub(crate) head: Option<String>,
}

/// The state, draft flag and head of the pull request at `url`, read with `gh` as [`create`]
/// runs it.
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
) -> Result<PullRead> {
    let target = pr_target_here(program, dir, search_path, url)?;
    let args = ["pr", "view", &target, "--json", "state,isDraft,headRefOid"];
    let printed = run(program, dir, search_path, &args, None)?;
    let trimmed = printed.trim();
    if trimmed.starts_with('{') {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct RawState {
            state: String,
            #[serde(default)]
            is_draft: Option<bool>,
            #[serde(default)]
            head_ref_oid: Option<String>,
        }

        let parsed: RawState = serde_json::from_str(trimmed).map_err(|source| Error::GitHub {
            command: "gh pr view".to_owned(),
            message: format!("invalid JSON: {source}"),
        })?;

        return Ok(PullRead {
            state: parse_pull_state(&parsed.state)?,
            is_draft: parsed.is_draft,
            head: parsed.head_ref_oid,
        });
    }

    Ok(PullRead {
        state: parse_pull_state(trimmed)?,
        is_draft: None,
        head: None,
    })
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
pub(crate) const MAX_CHECK_LOG_BYTES: usize = 48 * 1024;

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
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent flags the page reads from the reply's JSON"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GhPrComment {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) author: String,
    /// What the author is to the repository, in GitHub's word (`OWNER`, `MEMBER`,
    /// `COLLABORATOR`, `CONTRIBUTOR`, `NONE`, ...); empty when GitHub gives none.
    #[serde(default)]
    pub(crate) association: String,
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
    /// The id of the comment this one replies to, the first of its conversation.
    #[serde(default)]
    pub(crate) reply_to: Option<String>,
    /// Whether its conversation is resolved on GitHub. Only [`pr_comments`] reads it.
    #[serde(default)]
    pub(crate) resolved: bool,
    /// Its conversation, for an inline comment. Only [`pr_comments`] reads it.
    #[serde(default)]
    pub(crate) thread: Option<GhPrThread>,
}

/// What others said of a pull request, for the one who reviews it.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct GhPrTalk {
    /// The commit the pull request is at, which the lines of its comments are of.
    pub(crate) head: String,
    pub(crate) comments: Vec<GhPrComment>,
    /// The last approval or request for changes of each reviewer, when it still stands.
    pub(crate) reviews: Vec<GhPrReview>,
    /// The people whose review is asked for and not given yet.
    pub(crate) awaited: Vec<String>,
    /// How many more are: teams, and those GitHub does not name to this reader.
    #[serde(rename = "awaitedOthers")]
    pub(crate) awaited_others: usize,
    /// Whether the engineer opened it: GitHub takes no approval of one's own pull request, and no
    /// request for changes to it.
    #[serde(rename = "isOwn")]
    pub(crate) is_own: bool,
    /// The review the engineer posted last, whatever it said.
    #[serde(rename = "lastRead")]
    pub(crate) last_read: Option<LastRead>,
}

/// Where a pull request was when the engineer last reviewed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct LastRead {
    /// The commit they reviewed; `None` when a force push took it away.
    pub(crate) commit: Option<String>,
    pub(crate) at: String,
    /// Whether the pull request went to another base branch after it, by hand or as GitHub does
    /// when the branch is merged and deleted, or that branch was force-pushed: either changes what
    /// the pull request holds without a commit of its own.
    #[serde(rename = "baseChanged")]
    pub(crate) base_changed: bool,
}

/// An approval of a pull request, or a request for changes to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct GhPrReview {
    pub(crate) author: String,
    /// Whether they may write to the repository: GitHub counts no other approval.
    pub(crate) can_write: bool,
    /// `APPROVED` or `CHANGES_REQUESTED`.
    pub(crate) state: String,
    pub(crate) created_at: String,
    pub(crate) url: String,
    /// Whether it was made on a commit before the one the pull request is at now.
    pub(crate) outdated: bool,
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
    (!digits.is_empty()).then_some(digits)
}

/// The id of the GitHub Actions job a check's `detailsUrl` leads to
/// (`.../actions/runs/<id>/job/<id>`).
pub(crate) fn extract_actions_job_id(details_url: &str) -> Option<u64> {
    let (_, run) = details_url.split_once("/actions/runs/")?;
    let (_, job) = run.split_once("/job/")?;
    let digits: String = job.chars().take_while(char::is_ascii_digit).collect();

    digits.parse().ok()
}

/// An open GitHub pull request returned by `gh pr list`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    pub(crate) is_cross_repository: bool,
    #[serde(default)]
    pub(crate) mergeable: String,
    #[serde(default)]
    pub(crate) merge_state: String,
    #[serde(default)]
    pub(crate) auto_merge: bool,
    /// GitHub's decision, empty where no review is required.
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

impl PrReviewComment {
    /// The first of the lines it is on, when it is on several.
    fn first_line(&self) -> Option<u64> {
        self.start_line
            .filter(|&start| start >= 1 && start < self.line)
    }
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
    /// Actual verdict posted when GitHub required downgrading (for example, `APPROVE` or
    /// `REQUEST_CHANGES` on the caller's own pull request downgraded to `COMMENT`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) effective_verdict: Option<PrReviewVerdict>,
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
        args.extend(["--label", label]);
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

/// Updates the body of GitHub issue `number` using `gh issue edit --body-file -`.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails.
pub(crate) fn edit_issue_body(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
    body: &str,
) -> Result<()> {
    let num = number.to_string();
    let args = ["issue", "edit", num.as_str(), "--body-file", "-"];
    drop(run(program, dir, search_path, &args, Some(body))?);

    Ok(())
}

/// Posts `body` as a comment on GitHub issue `number` using `gh issue comment`.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails (not signed in, missing issue, or no GitHub remote).
pub(crate) fn comment_issue(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
    body: &str,
) -> Result<String> {
    let num = number.to_string();
    let args = ["issue", "comment", num.as_str(), "--body-file", "-"];
    let printed = run(program, dir, search_path, &args, Some(body))?;

    Ok(printed.trim().to_owned())
}

/// Close state reason passed to `gh issue close --reason`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum IssueCloseReason {
    /// Issue was fixed or implemented (`--reason completed`).
    #[default]
    Completed,
    /// Issue is obsolete, irrelevant, or won't be done (`--reason "not planned"`).
    NotPlanned,
}

impl IssueCloseReason {
    fn as_gh_arg(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::NotPlanned => "not planned",
        }
    }
}

/// Closes GitHub issue `number` with `reason` using `gh issue close`.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails (not signed in, missing issue, or lacking permission).
pub(crate) fn close_issue(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
    reason: IssueCloseReason,
) -> Result<()> {
    let num = number.to_string();
    let args = [
        "issue",
        "close",
        num.as_str(),
        "--reason",
        reason.as_gh_arg(),
    ];
    drop(run(program, dir, search_path, &args, None)?);

    Ok(())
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
    /// GitHub rejected the probe with HTTP 403/429 rate-limiting; callers must avoid firing
    /// additional `gh issue list` / `gh pr list` calls that would worsen exhaustion.
    RateLimited,
}

/// Checks whether a repository's GitHub events stream changed since `prev_etag` using a conditional
/// `If-None-Match` request (`gh api -i repos/{owner}/{repo}/events?per_page=1`) to `host`. Returns
/// [`EtagCheck::RateLimited`] on HTTP 403/429 rate-limit responses so callers do not amplify
/// exhaustion, and falls back to [`EtagCheck::Changed(None)`] on other transient errors.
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
        Err(Error::GitHub { message, .. }) if says_rate_limited(&message) => EtagCheck::RateLimited,
        Err(_) => EtagCheck::Changed(None),
    }
}

/// Whether `gh`'s failure text indicates a GitHub API rate limit (HTTP 429 or 403 rate limit).
fn says_rate_limited(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("http 429")
        || lower.contains("rate limit exceeded")
        || lower.contains("secondary rate limit")
        || lower.contains("too many requests")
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
        "number,title,body,url,labels,assignees,author,headRefName,headRefOid,baseRefName,isDraft,isCrossRepository,mergeable,mergeStateStatus,autoMergeRequest,reviewDecision,statusCheckRollup,additions,deletions,changedFiles,createdAt,updatedAt",
    ];
    let stdout = run(program, dir, search_path, &args, None)?;

    let mut raw: Vec<Value> = serde_json::from_str(&stdout).map_err(|e| Error::GitHub {
        command: "gh pr list".to_owned(),
        message: format!("invalid JSON: {e}"),
    })?;
    check_runs::name_sources(&mut raw, |host, query| {
        graphql(program, dir, search_path, host, query).ok()
    });

    Ok(raw.iter().filter_map(parse_pr_value).collect())
}

/// Runs GraphQL `query` on `host` (`gh api graphql`) from `dir`, and gives GitHub's reply: its
/// `data`, and its `errors` when part of the query failed. `gh` exits with an error then too
/// (a repository not found, or not readable), and what it printed is the reply all the same.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` could not run, or printed no reply (not signed in, offline).
pub(crate) fn graphql(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    host: &str,
    query: &str,
) -> Result<Value> {
    let query_arg = format!("query={query}");
    let args = [
        "api",
        "graphql",
        "--hostname",
        host,
        "-f",
        query_arg.as_str(),
    ];
    let exit = run_exit(
        program,
        dir,
        search_path,
        &args,
        None,
        Keep::Head(MAX_GH_OUTPUT),
    )?;
    let reply = (!exit.cut)
        .then(|| serde_json::from_slice::<Value>(&exit.stdout).ok())
        .flatten()
        .filter(|reply| reply.get("data").is_some() || reply.get("errors").is_some());

    reply.ok_or_else(|| {
        let stderr = String::from_utf8_lossy(&exit.stderr);
        let said = message_end(stderr.trim());
        Error::GitHub {
            command: "gh api graphql".to_owned(),
            message: if said.is_empty() {
                "it printed no reply".to_owned()
            } else {
                said.into_owned()
            },
        }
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

/// The unified diff of pull request `number`, last known at commit `known`, and the commit it is
/// of. The diff itself does not name it: it is the one the pull request was at both before the
/// diff was read and after.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails, or when the pull request moves on at every try.
pub(crate) fn pr_diff_and_head(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    (number, known): (u64, Option<String>),
) -> Result<(String, Option<String>)> {
    let mut before = known;
    for _ in 0..3 {
        let diff = pr_diff(program, dir, search_path, number)?;
        let after = pr_head(program, dir, search_path, number)?.oid;
        if after == before {
            return Ok((diff, after));
        }

        before = after;
    }

    Err(Error::GitHub {
        command: "gh pr diff".to_owned(),
        message: format!("commits were pushed to #{number} while its diff was read"),
    })
}

/// Whether [`pr_diff`] failed with `error` because the pull request changes more than GitHub
/// gives a diff of.
pub(crate) fn is_diff_too_large(error: &Error) -> bool {
    matches!(error, Error::GitHub { message, .. }
        if message.contains("HTTP 406") || message.contains("diff exceeded the maximum"))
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
        from_fork: flag(&val, "isCrossRepository"),
    })
}

/// Extracts the positive pull-request number from a GitHub `/pull/<n>` URL, if valid.
pub(crate) fn pr_number_from_url(url: &str) -> Option<u64> {
    let (_, owner, name, number) = pr_url_parts(url.trim())?;
    (!owner.is_empty() && !name.is_empty()).then_some(number)
}

/// The host, owner, repository name and number a `https://<host>/<owner>/<name>/pull/<n>` URL
/// names; the owner and the name may be empty.
fn pr_url_parts(url: &str) -> Option<(&str, &str, &str, u64)> {
    let host = url_host(url)?;
    let mut parts = url.split('/').skip(3);
    let (owner, name, pull, number) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let number = number.split(['?', '#']).next()?.parse::<u64>().ok()?;

    (pull == "pull" && number >= 1).then_some((host, owner, name, number))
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

    let Some((host, owner, name, number)) = pr_url_parts(trimmed) else {
        return Err(Error::BadRequest(format!(
            "invalid PR target {target:?}: expected https://<host>/<owner>/<repo>/pull/<n>"
        )));
    };

    let slug = format!("{owner}/{name}");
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
/// GitHub merges a closed pull request as well when it is asked to, and `gh` asks: its state is
/// read first, and one that is closed is refused. One merged meanwhile needs no merge.
///
/// `gh` ends well too when it only put the pull request in its base branch's merge queue, so
/// GitHub is asked whether it is merged: nothing is to be cleaned up before it is.
///
/// # Errors
///
/// [`Error::BadRequest`] when `url` is not a valid PR target, [`Error::PipelineConflict`] when
/// it is closed, [`Error::MergeWaits`] when it is not merged yet, or [`Error::GitHub`] when `gh`
/// fails, or says nothing of how the merge went.
pub(crate) fn pr_merge(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    merge: &PrMerge<'_>,
) -> Result<()> {
    let PrMerge { url, method, head } = *merge;
    let target = pr_target_here(program, dir, search_path, url)?;
    let read_state = || {
        let args = ["pr", "view", &target, "--json", "state", "--jq", ".state"];
        run(program, dir, search_path, &args, None).and_then(|state| parse_pull_state(state.trim()))
    };

    match read_state()? {
        PullState::Open => {}
        PullState::Merged => return Ok(()),
        PullState::Closed => {
            return Err(Error::PipelineConflict(format!(
                "PR #{target} is closed on GitHub: reopen it there to merge it"
            )));
        }
    }

    let mut args = vec!["pr", "merge", &target, method.cli_flag()];
    if let Some(head) = head.map(str::trim).filter(|head| !head.is_empty()) {
        args.extend(["--match-head-commit", head]);
    }

    drop(run(program, dir, search_path, &args, None)?);

    // One read that fails says nothing of the merge: the next may tell.
    let mut unread = None;
    for wait in MERGE_READS {
        std::thread::sleep(wait);
        match read_state() {
            Ok(PullState::Merged) => return Ok(()),
            Ok(_) => unread = None,
            Err(error) => unread = Some(error),
        }
    }

    Err(unread.map_or_else(
        || Error::MergeWaits(format!("#{target}")),
        |error| Error::GitHub {
            command: "gh pr view".to_owned(),
            message: format!(
                "the merge of #{target} was sent, but whether GitHub merged it could not be \
                 read: {}",
                error_chain(&error)
            ),
        },
    ))
}

/// How long [`pr_merge`] waits before each time it asks whether the pull request is merged: a
/// read right after the merge may still answer from before it.
const MERGE_READS: [Duration; 3] = [
    Duration::ZERO,
    Duration::from_millis(500),
    Duration::from_secs(1),
];

/// How a pull request landed, as GitHub says once it is merged. What cannot be read is false.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct MergeLanding {
    /// It went into its repository's default branch: GitHub closes the issues a pull request
    /// names only then. An issue wrongly taken for closed loses its work, and the Hub's next
    /// read tells one that is.
    pub(crate) closes_issues: bool,
    /// It was closed when it was merged. GitHub merges a closed one all the same, by each of its
    /// ways to, so one closed right after [`pr_merge`] read its state can only be told of.
    pub(crate) was_closed: bool,
}

/// How merged pull request `url` landed.
pub(crate) fn merge_landing(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    url: &str,
) -> MergeLanding {
    let read = |args: &[&str]| run(program, dir, search_path, args, None).ok();
    let Some(printed) = pr_target_here(program, dir, search_path, url)
        .ok()
        .and_then(|target| {
            let fields = ["--json", "baseRefName,closedAt,mergedAt"];
            let jq = ["--jq", "[.baseRefName, .closedAt, .mergedAt] | @tsv"];

            read(&[&["pr", "view", &target][..], &fields, &jq].concat())
        })
    else {
        return MergeLanding::default();
    };

    let mut fields = printed.trim_end().split('\t');
    let base = fields.next().unwrap_or_default().trim();
    let default = read(&[
        "repo",
        "view",
        "--json",
        "defaultBranchRef",
        "--jq",
        ".defaultBranchRef.name",
    ]);

    // A merge closes it in the same second or just after: closed before, it was not open. Both
    // times are in UTC and of one form, so they compare as text.
    let was_closed = fields
        .next()
        .zip(fields.next())
        .is_some_and(|(closed, merged)| !closed.is_empty() && closed < merged);

    MergeLanding {
        closes_issues: !base.is_empty() && default.is_some_and(|default| default.trim() == base),
        was_closed,
    }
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
    (!login.is_empty() && !login.contains(char::is_whitespace)).then(|| login.to_owned())
}

/// Fetches the logs of the failed jobs of GitHub Actions workflow run `run_id`, each without the
/// cleanup after it, within `most` bytes ([`ci_log::readable`]).
///
/// # Errors
///
/// [`Error::BadRequest`] when `run_id` is not numeric, or [`Error::GitHub`] when `gh` fails.
pub(crate) fn run_failed_log(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    run_id: &str,
    most: usize,
) -> Result<String> {
    let trimmed = run_id.trim();
    if trimmed.is_empty() || !trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Err(Error::BadRequest(format!("invalid run_id {run_id:?}")));
    }

    let args = ["run", "view", trimmed, "--log-failed"];
    // Only its end is kept, so a log past what `gh` output may hold still gives that end.
    let raw = run_keeping(
        program,
        dir,
        search_path,
        &args,
        None,
        Keep::Tail(MAX_GH_OUTPUT),
    )?;

    Ok(ci_log::readable(whole_lines(&raw), ci_log::Of::Run, most))
}

/// The end of a log `raw` that `gh` output was cut to ([`MAX_GH_OUTPUT`]) from its first whole line
/// on: the rest of a line reads as one of another job. All of a log that was not cut.
fn whole_lines(raw: &str) -> &str {
    let is_cut = raw.len() >= MAX_GH_OUTPUT;
    let rest = raw.split_once('\n').map_or("", |(_, rest)| rest);

    if is_cut && !rest.is_empty() {
        rest
    } else {
        raw
    }
}

/// Fetches the log of GitHub Actions job `job`, without the cleanup after it, within
/// [`MAX_CHECK_LOG_BYTES`]. It is there once the job ended, though others of its run go on.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails, as for a log GitHub no longer keeps.
pub(crate) fn job_log(program: &Path, dir: &Path, search_path: &OsStr, job: u64) -> Result<String> {
    let repo = resolve_repo(program, dir, search_path)?;
    let path = format!("repos/{}/actions/jobs/{job}/logs", repo.slug);
    let args = ["api", &path, "--hostname", &repo.host];
    let keep = Keep::Tail(MAX_GH_OUTPUT);
    let raw = run_keeping(program, dir, search_path, &args, None, keep)?;

    Ok(ci_log::readable(
        whole_lines(&raw),
        ci_log::Of::Job,
        MAX_CHECK_LOG_BYTES,
    ))
}

/// Fetches both inline review comments, with which are resolved, and conversation comments on PR
/// `number`.
///
/// # Errors
///
/// [`Error::GitHub`] when any of it cannot be read: a list missing some would read as all, and a
/// comment dealt with as one still to address.
pub(crate) fn pr_comments(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Result<Vec<GhPrComment>> {
    Ok(pr_talk(program, dir, search_path, number)?.comments)
}

/// Fetches the comments of PR `number`, as [`pr_comments`] does, with who approved it, who asked
/// for changes and whose review is awaited.
///
/// # Errors
///
/// As [`pr_comments`].
pub(crate) fn pr_talk(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Result<GhPrTalk> {
    std::thread::scope(|scope| {
        let inline =
            scope.spawn(move || fetch_inline_pr_comments(program, dir, search_path, number));
        let standing = scope.spawn(move || fetch_standing(program, dir, search_path, number));
        let conversation = fetch_conversation_pr_comments(program, dir, search_path, number);
        let mut out = inline
            .join()
            .expect("the inline comments thread does not panic")?;
        let (threads, mut talk) = standing
            .join()
            .expect("the resolved comments thread does not panic")?;
        for comment in &mut out {
            let first = comment.reply_to.as_ref();
            let found = threads
                .get(&comment.id)
                .or_else(|| first.and_then(|first| threads.get(first)));
            if let Some((thread, resolved)) = found {
                comment.resolved = *resolved;
                comment.thread = Some(thread.clone());
            }
        }
        out.extend(conversation?);
        talk.comments = out;

        Ok(talk)
    })
}

/// How many pages of a hundred conversations are read of a pull request, at most.
const MAX_THREAD_PAGES: usize = 20;

/// By the id ([`GhPrComment::id`]) of each of its first hundred comments, the later ones being
/// replies to the first, every conversation on the diff of PR `number` with whether it is resolved,
/// and where its reviews stand, a [`GhPrTalk`] without comments: only GraphQL says either.
///
/// # Errors
///
/// [`Error::GitHub`] when they cannot all be read.
fn fetch_standing(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Result<(Threads, GhPrTalk)> {
    let repo = resolve_repo(program, dir, search_path)?;
    let unread = || Error::GitHub {
        command: "gh api graphql".to_owned(),
        message: format!("which comments of #{number} are resolved could not be read"),
    };
    let (owner, name) = repo.slug.split_once('/').ok_or_else(unread)?;
    let mut found = Threads::new();
    let mut after = String::new();
    for _ in 0..MAX_THREAD_PAGES {
        let query = format!(
            "query {{ repository(owner: {}, name: {}) {{ pullRequest(number: {number}) {{ \
             headRefOid viewerDidAuthor reviewThreads(first: 100{after}) {{ pageInfo {{ hasNextPage endCursor }} \
             nodes {{ id isResolved viewerCanReply viewerCanResolve viewerCanUnresolve \
             comments(first: 100) {{ nodes {{ databaseId }} }} }} }} \
             latestOpinionatedReviews(first: 100) {{ nodes {{ state submittedAt url \
             authorCanPushToRepository author {{ login }} commit {{ oid }} }} }} \
             reviews(last: 100) {{ nodes {{ viewerDidAuthor state submittedAt body commit {{ oid }} \
             comments(first: 1) {{ totalCount nodes {{ replyTo {{ id }} }} }} }} }} \
             timelineItems(last: 1, itemTypes: [BASE_REF_CHANGED_EVENT, \
             AUTOMATIC_BASE_CHANGE_SUCCEEDED_EVENT, BASE_REF_FORCE_PUSHED_EVENT]) {{ nodes {{ \
             ... on BaseRefChangedEvent {{ createdAt }} \
             ... on AutomaticBaseChangeSucceededEvent {{ createdAt }} \
             ... on BaseRefForcePushedEvent {{ createdAt }} }} }} \
             reviewRequests(first: 100) {{ nodes {{ requestedReviewer {{ \
             ... on User {{ login }} ... on Bot {{ login }} ... on Mannequin {{ login }} \
             }} }} }} }} }} }}",
            Value::from(owner),
            Value::from(name),
        );
        let reply = graphql(program, dir, search_path, &repo.host, &query)?;
        let pull = &reply["data"]["repository"]["pullRequest"];
        let threads = &pull["reviewThreads"];
        let Some(nodes) = threads["nodes"].as_array() else {
            let why = reply["errors"][0]["message"].as_str();

            return Err(why.map_or_else(unread, |why| Error::GitHub {
                command: "gh api graphql".to_owned(),
                message: message_end(why.trim()).into_owned(),
            }));
        };
        for thread in nodes {
            let known = conversation::thread_of(thread);
            let comments = thread["comments"]["nodes"].as_array();
            let ids = comments
                .into_iter()
                .flatten()
                .filter_map(|comment| comment["databaseId"].as_u64());
            found.extend(ids.map(|id| (inline_id(id), known.clone())));
        }

        let page = &threads["pageInfo"];
        if page["hasNextPage"].as_bool() != Some(true) {
            return Ok((found, reviews_of(pull)));
        }

        let cursor = page["endCursor"].as_str().ok_or_else(unread)?;
        after = format!(", after: {}", Value::from(cursor));
    }

    Err(unread())
}

/// Where the reviews of `pull` stand, as GraphQL replied: a [`GhPrTalk`] without comments.
fn reviews_of(pull: &Value) -> GhPrTalk {
    let nodes = |key: &str| pull[key]["nodes"].as_array().into_iter().flatten();
    // A dismissed review is listed too, and no longer stands.
    let reviews = nodes("latestOpinionatedReviews")
        .filter(|review| {
            matches!(
                review["state"].as_str(),
                Some("APPROVED" | "CHANGES_REQUESTED")
            )
        })
        .map(|review| GhPrReview {
            author: login(review, "author"),
            can_write: flag(review, "authorCanPushToRepository"),
            state: text(review, "state"),
            created_at: text(review, "submittedAt"),
            url: text(review, "url"),
            // The commit of some is null once a force push took it away: it is no head either.
            outdated: review["commit"]["oid"].as_str() != pull["headRefOid"].as_str(),
        })
        .collect();
    let awaited: Vec<String> = nodes("reviewRequests")
        .map(|request| login(request, "requestedReviewer"))
        .filter(|name| !name.is_empty())
        .collect();
    let awaited_others = nodes("reviewRequests").count() - awaited.len();

    GhPrTalk {
        head: text(pull, "headRefOid"),
        comments: Vec::new(),
        reviews,
        awaited,
        awaited_others,
        is_own: flag(pull, "viewerDidAuthor"),
        last_read: nodes("reviews").rev().find_map(last_read).map(|last| {
            let changed = nodes("timelineItems").map(|event| text(event, "createdAt"));

            LastRead {
                // GitHub's times are all of one form, so their order is that of their text.
                base_changed: changed.max().is_some_and(|at| at > last.at),
                ..last
            }
        }),
    }
}

/// `review` as the engineer's last look at the pull request, or `None` when it is none: another's,
/// one not posted yet, or mere replies in conversations or one comment on a line, which GitHub
/// makes a review of the commit the pull request is at then, whether all of it was read or not.
fn last_read(review: &Value) -> Option<LastRead> {
    let comments = &review["comments"];
    let is_remark = text(review, "state") == "COMMENTED"
        && text(review, "body").trim().is_empty()
        && (comments["totalCount"].as_u64() <= Some(1)
            || comments["nodes"][0]["replyTo"].is_object());
    if !flag(review, "viewerDidAuthor") || text(review, "state") == "PENDING" || is_remark {
        return None;
    }

    Some(LastRead {
        commit: review["commit"]["oid"].as_str().map(str::to_owned),
        at: text(review, "submittedAt"),
        base_changed: false,
    })
}

/// The [`GhPrComment::id`] of the inline comment GitHub numbers `id`.
fn inline_id(id: u64) -> String {
    format!("rc-{id}")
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
                    .map_or_else(String::new, inline_id),
                author: login(&item, "user"),
                association: text(&item, "author_association"),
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
                reply_to: item
                    .get("in_reply_to_id")
                    .and_then(Value::as_u64)
                    .map(inline_id),
                resolved: false,
                thread: None,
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

/// The comments of issue `number`, in the order they were made.
///
/// # Errors
///
/// [`Error::GitHub`] when `gh` fails or returns unreadable JSON.
pub(crate) fn issue_comments(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    number: u64,
) -> Result<Vec<GhPrComment>> {
    let num = number.to_string();
    let args = ["issue", "view", &num, "--json", "comments"];
    let printed = run(program, dir, search_path, &args, None)?;
    let val: Value = serde_json::from_str(&printed).map_err(|error| Error::GitHub {
        command: "gh issue view".to_owned(),
        message: format!("invalid JSON: {error}"),
    })?;

    Ok(conversation_comments(
        val.get("comments"),
        "ic",
        "createdAt",
        Some("url"),
    ))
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

/// The comments (or reviews) of `items`, as `gh pr view` lists them, that say something and were
/// not hidden on GitHub (spam, or out of date): one without an id is given `<prefix>-<index>`, its
/// time is read from `date_key`, and its address from `url_key`, for those that have one.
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
            let is_shown = !body.is_empty() && !flag(item, "isMinimized");
            is_shown.then(|| GhPrComment {
                id: item
                    .get("id")
                    .and_then(Value::as_str)
                    .map_or_else(|| format!("{prefix}-{idx}"), str::to_owned),
                author: login(item, "author"),
                association: text(item, "authorAssociation"),
                body: body.to_owned(),
                path: None,
                line: None,
                outdated: false,
                before: false,
                created_at: text(item, date_key),
                url: url_key.map_or_else(String::new, |key| text(item, key)),
                is_review_comment: false,
                reply_to: None,
                resolved: false,
                thread: None,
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

/// The boolean `item` holds at `key`, or `false`.
fn flag(item: &Value, key: &str) -> bool {
    item.get(key).and_then(Value::as_bool).unwrap_or(false)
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
        is_draft: flag(&val, "isDraft"),
        base_ref: str_field("baseRefName"),
        head_ref: str_field("headRefName"),
        head_oid: str_field("headRefOid"),
        diff,
        checks,
        comments,
        comments_error,
    })
}

mod check_runs;
mod ci_log;
use check_runs::latest_checks;
pub(crate) mod closing;
pub(crate) mod compare;
pub(crate) mod conversation;
pub(crate) mod issue_talk;
use conversation::{GhPrThread, Threads};
pub(crate) mod pull_file;
mod reviews;
use reviews::resolve_repo;
#[cfg(test)]
use reviews::{
    CUT_NOTE, GhRepo, Landing, MAX_REVIEW_BODY, Naming, append_folded_comments,
    build_review_payload, diff_commentable_hunks, folded_line, indexes_of, partition_comments,
    settle, timed_out, unquote_c_style,
};
pub(crate) use reviews::{
    PrReviewSubmission, diff_header_path, post_own_review, remote_url_host, submit_pr_review,
    url_host,
};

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
        is_draft: flag(item, "isDraft"),
        is_cross_repository: flag(item, "isCrossRepository"),
        mergeable: text(item, "mergeable"),
        merge_state: text(item, "mergeStateStatus"),
        auto_merge: item
            .get("autoMergeRequest")
            .is_some_and(|request| !request.is_null()),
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
    let items = latest_checks(rollup);
    let mut out = Vec::with_capacity(items.len());
    for entry in items {
        // A check run's field, else a commit status's name for the same thing.
        let either = |run: &str, status: &str| {
            let value = text(entry, run);
            if value.is_empty() {
                text(entry, status)
            } else {
                value
            }
        };
        let name = either("name", "context");
        if name.is_empty() {
            continue;
        }
        out.push(GhCheck {
            name,
            status: either("status", "state"),
            conclusion: text(entry, "conclusion"),
            details_url: either("detailsUrl", "targetUrl"),
            workflow_name: text(entry, "workflowName"),
        });
    }

    out
}

fn summarize_checks(rollup: Option<&Value>) -> String {
    let items = latest_checks(rollup);
    if items.is_empty() {
        return String::new();
    }

    let (mut saw_pending, mut saw_failure, mut saw_pass) = (false, false, false);
    // Pending on someone's approval (a deployment's protection rule): it may wait for days,
    // and hides no failure meanwhile.
    let mut saw_waiting = false;
    for entry in &items {
        // A pass or a failure made of a doubt would be told as news, and the fix rule act on it.
        if check_runs::awaits_source(entry, &items) {
            saw_pending = true;
            continue;
        }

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
    let state = if saw_pending {
        "pending"
    } else if saw_failure {
        "failing"
    } else if saw_waiting {
        "pending"
    } else if saw_pass {
        "passing"
    } else {
        ""
    };

    state.to_owned()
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
    run_keeping(
        program,
        dir,
        search_path,
        args,
        input,
        Keep::Head(MAX_GH_OUTPUT),
    )
}

/// [`run`], keeping of its output what `keep` says. Output past a [`Keep::Head`] is an error:
/// a diff or a JSON list cut short reads as whole, or fails to parse. A [`Keep::Tail`] is for
/// a log, whose errors are at its end.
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
    let failed = |message| gh_failed(args, message);

    let exit = run_exit(program, dir, search_path, args, input, keep)?;
    let Some(status) = exit.status else {
        return Err(failed("could not wait for it to exit".to_owned()));
    };

    let stdout = String::from_utf8_lossy(&exit.stdout).into_owned();
    // A failure says why first, though it printed too much as well (a diff cut off by a 502):
    // its words, then what it printed. Output that long is no message, and is left out of one;
    // what is shown of either is its end, where the reason is, at most a few KiB.
    if !status.success() {
        let stderr = String::from_utf8_lossy(&exit.stderr);
        let err = message_end(stderr.trim());
        let out = message_end(if exit.cut { "" } else { stdout.trim() });
        let combined = match (err.is_empty(), out.is_empty()) {
            (false, false) => format!("{err} ({out})"),
            (false, true) => err.into_owned(),
            (true, false) => out.into_owned(),
            (true, true) => format!("exited with status {status}"),
        };

        return Err(failed(combined));
    }

    if exit.cut && matches!(keep, Keep::Head(_)) {
        return Err(failed(format!(
            "it printed more than {} MiB",
            MAX_GH_OUTPUT / (1024 * 1024)
        )));
    }

    Ok(stdout)
}

/// The error of `gh` run with `args`, named by the first two (`gh pr view`).
fn gh_failed(args: &[&str], message: String) -> Error {
    Error::GitHub {
        command: format!("gh {}", args[..args.len().min(2)].join(" ")),
        message,
    }
}

/// Runs `gh` as [`run_keeping`] does, and gives how it exited, whatever its status: an error
/// only when it could not start or did not end within `GH_TIMEOUT`.
#[expect(
    clippy::too_many_arguments,
    reason = "`run`'s five, and what to keep of a long output"
)]
fn run_exit(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    args: &[&str],
    input: Option<&str>,
    keep: Keep,
) -> Result<child::Exit> {
    let failed = |message| gh_failed(args, message);
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(dir)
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
        .env("NO_COLOR", "1");
    // A gh that closed its output is waited for, not killed: it may still be finishing.
    let limits = child::Limits {
        timeout: GH_TIMEOUT,
        stdout: keep,
        stderr: Some(Keep::Head(MAX_GH_OUTPUT)),
        end_group: false,
    };

    match child::run(&mut command, input.map(str::as_bytes), &limits, None) {
        child::Outcome::Exited(exit) => Ok(exit),
        child::Outcome::NotStarted(error) => Err(failed(error.to_string())),
        child::Outcome::TimedOut => Err(failed(format!(
            "timed out after {} s",
            GH_TIMEOUT.as_secs()
        ))),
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

#[cfg(test)]
mod tests;
