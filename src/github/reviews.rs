//! Pull request review submission, inline diff comment folding, and repository host resolution.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::{
    PrCommentSide, PrReviewComment, PrReviewOutcome, PrReviewVerdict, current_user, json_pages, run,
};
use crate::error::{Error, Result};
use crate::repo::FileStamp;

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

/// Whether GitHub rejected a review because the caller authored the pull request (GitHub
/// forbids `APPROVE` and `REQUEST_CHANGES` on one's own PR, while `COMMENT` succeeds).
fn is_own_pr_verdict_error(error: &Error) -> bool {
    let Error::GitHub { message, .. } = error else {
        return false;
    };
    message.to_ascii_lowercase().contains("own pull request")
}

/// Submits a pull request review (with optional inline comments) to GitHub via `gh`.
///
/// Inline comments that fall outside the PR's diff hunks (or when GitHub rejects inline
/// placement with HTTP 422) are automatically folded into a `### Line comments` section
/// of the review body so the review is never lost. When GitHub rejects `APPROVE` or
/// `REQUEST_CHANGES` on the caller's own pull request, the review is retried as `COMMENT`
/// (preserving inline comments) and [`PrReviewOutcome::effective_verdict`] reports the
/// downgraded verdict.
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
    check_comments(review.comments)?;

    match submit_pr_review_once(program, dir, search_path, review) {
        Ok(outcome) => Ok(outcome),
        Err(error)
            if review.verdict != PrReviewVerdict::Comment && is_own_pr_verdict_error(&error) =>
        {
            let comment_review = PrReviewSubmission {
                verdict: PrReviewVerdict::Comment,
                ..*review
            };
            let mut outcome = submit_pr_review_once(program, dir, search_path, &comment_review)?;
            outcome.effective_verdict = Some(PrReviewVerdict::Comment);
            Ok(outcome)
        }
        Err(error) => Err(error),
    }
}

/// Refuses a comment without a file, a line or words.
fn check_comments(comments: &[PrReviewComment]) -> Result<()> {
    for c in comments {
        if c.path.trim().is_empty() || c.line == 0 || c.body.trim().is_empty() {
            return Err(Error::BadRequest(format!(
                "invalid inline review comment on {:?}:{} (path, line >= 1, and body are required)",
                c.path, c.line
            )));
        }
    }

    Ok(())
}

/// Posts the engineer's own `review` on its `commit_id`, the commit they read, all of it or
/// nothing: on a pull request pushed to since, it is a review of the older commit, as GitHub says.
/// A comment written on another commit's lines goes into the body, which names it.
///
/// # Errors
///
/// [`Error::BadRequest`] for a comment or a request for changes without words, on lines or of the
/// whole, or for more than GitHub takes; [`Error::GitHub`] when `gh` fails.
pub(crate) fn post_own_review(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    review: &PrReviewSubmission<'_>,
) -> Result<()> {
    check_comments(review.comments)?;

    let verdict = review.verdict;
    let own = review.body.trim();
    let is_approval = verdict == PrReviewVerdict::Approve;
    if own.is_empty() && review.comments.is_empty() && !is_approval {
        return Err(Error::BadRequest("a review needs your words".to_owned()));
    }

    let (inline, folded) = partition_comments(review.comments, None, review.commit_id);
    let (body, left_out) = append_folded_comments(own, &folded, review.commit_id);
    if own.chars().count() > MAX_REVIEW_WORDS || left_out > 0 {
        return Err(Error::BadRequest(format!(
            "a review takes at most {MAX_REVIEW_WORDS} characters, with your comments on \
             earlier commits, which are posted in it"
        )));
    }

    // Only an approval may say nothing of the whole.
    let body = if is_approval {
        &body
    } else {
        posted_body(verdict, &body)
    };
    let repo = resolve_repo(program, dir, search_path)?;
    let landing = Landing::before(program, dir, search_path, Some(repo.clone()), review.number);
    let input = build_review_payload(review, &inline, body);
    let posted = post_review(program, dir, search_path, (&repo, review.number), &input);

    settle(posted, landing.as_ref(), verdict, body)
}

/// Posts the review `input` ([`build_review_payload`]) of pull request `number` of `repo`.
fn post_review(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    (repo, number): (&GhRepo, u64),
    input: &str,
) -> Result<()> {
    let endpoint = format!("repos/{}/pulls/{number}/reviews", repo.slug);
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

    run(program, dir, search_path, &args, Some(input)).map(drop)
}

fn submit_pr_review_once(
    program: &Path,
    dir: &Path,
    search_path: &OsStr,
    review: &PrReviewSubmission<'_>,
) -> Result<PrReviewOutcome> {
    let verdict = review.verdict;
    let (inline, folded) = partition_comments(review.comments, review.diff, review.commit_id);
    let (combined_body, left) = append_folded_comments(review.body, &folded, review.commit_id);
    // What a post of `inline_posted` comments inline, and `folded` in the body but for its last
    // `left`, did.
    let outcome = |inline_posted, folded: &[&PrReviewComment], left| {
        let (kept, left_out) = folded.split_at(folded.len() - left);

        PrReviewOutcome {
            inline_posted,
            folded_into_body: kept.len(),
            left_out: indexes_of(review.comments, left_out),
            not_recorded: None,
            effective_verdict: None,
        }
    };

    // GitHub requires a body with a comment or a request for changes, inline comments or not.
    let combined_body = posted_body(verdict, &combined_body).to_owned();

    if inline.is_empty() {
        let landing = Landing::before(program, dir, search_path, None, review.number);
        settle(
            submit_body_only_review(program, dir, search_path, review, &combined_body),
            landing.as_ref(),
            verdict,
            &combined_body,
        )?;

        return Ok(outcome(0, &folded, left));
    }

    let repo = resolve_repo(program, dir, search_path)?;
    let landing = Landing::before(program, dir, search_path, Some(repo.clone()), review.number);

    let input = build_review_payload(review, &inline, &combined_body);

    match post_review(program, dir, search_path, (&repo, review.number), &input) {
        Ok(()) => Ok(outcome(inline.len(), &folded, left)),
        Err(error) if verdict != PrReviewVerdict::Comment && is_own_pr_verdict_error(&error) => {
            // Let the caller retry with `COMMENT` while keeping inline comments intact.
            Err(error)
        }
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
                verdict,
                posted_body(verdict, &fallback),
            )?;

            Ok(outcome(0, &all_refs, left))
        }
        Err(error) => {
            settle(Err(error), landing.as_ref(), verdict, &combined_body)?;
            Ok(outcome(inline.len(), &folded, left))
        }
    }
}

/// Whether `gh` gave up waiting on a call ([`GH_TIMEOUT`]): GitHub may have done it anyway.
pub(super) fn timed_out(error: &Error) -> bool {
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
pub(super) struct Landing {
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
    pub(super) fn before(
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
    pub(super) fn landed(&self, verdict: PrReviewVerdict, body: &str, wait: Duration) -> bool {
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
pub(super) struct GhRepo {
    pub(super) host: String,
    pub(super) slug: String,
}

type ResolvedRepos = HashMap<(PathBuf, PathBuf), (FileStamp, GhRepo)>;

/// Cached `gh repo view` lookups keyed by `(program, dir)` and stamped with the repository's
/// `.git/config` [`FileStamp`], avoiding an extra GitHub API round-trip on every PR
/// state check or review action while invalidating whenever the config changes (including in
/// linked git worktrees).
static RESOLVED_REPOS: LazyLock<Mutex<ResolvedRepos>> = LazyLock::new(Mutex::default);

fn git_config_stamp(dir: &Path) -> Option<FileStamp> {
    let dot_git = dir.join(".git");
    let config = if dot_git.is_dir() {
        dot_git.join("config")
    } else if dot_git.is_file() {
        let content = std::fs::read_to_string(&dot_git).ok()?;
        let gitdir = content.trim().strip_prefix("gitdir:")?.trim();
        // `join` keeps an absolute path as it is.
        let git_dir = dir.join(gitdir);
        let common = std::fs::read_to_string(git_dir.join("commondir"))
            .map_or_else(|_| git_dir.clone(), |common| git_dir.join(common.trim()));
        common.join("config")
    } else {
        return None;
    };
    FileStamp::at(&config)
}

/// The repository `gh` works on in `dir`, read from its web address (`gh repo view --json
/// url`), so a call to `gh api`, which goes to github.com unless told a host, can name both.
pub(super) fn resolve_repo(program: &Path, dir: &Path, search_path: &OsStr) -> Result<GhRepo> {
    let stamp = git_config_stamp(dir);
    let key = (program.to_path_buf(), dir.to_path_buf());
    if let Some(current_stamp) = stamp
        && let Ok(cache) = RESOLVED_REPOS.lock()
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
        && let Ok(mut cache) = RESOLVED_REPOS.lock()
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
    plain_host(rest.split('/').next()?)
}

/// `host`, when it can be a host's name: not empty, no option (`-x`), and no blank or `/` in it.
fn plain_host(host: &str) -> Option<&str> {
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
        authority.rsplit('@').next().unwrap_or(authority)
    } else {
        trimmed.split_once('@')?.1
    };
    // An IPv6 address is in brackets, and holds colons of its own.
    let host = if host.starts_with('[') {
        &host[..=host.find(']')?]
    } else {
        host.split(':').next()?
    };

    plain_host(host)
}

fn normalize_review_path(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix("./").unwrap_or(trimmed)
}

pub(super) fn build_review_payload(
    review: &PrReviewSubmission<'_>,
    inline: &[&PrReviewComment],
    body: &str,
) -> String {
    let comments: Vec<Value> = inline
        .iter()
        .map(|c| {
            let side = c.side.as_api_str();
            let mut comment = json!({
                "path": normalize_review_path(&c.path),
                "line": c.line,
                "side": side,
                "body": c.body.trim(),
            });
            if let Some(start) = c.first_line() {
                comment["start_line"] = start.into();
                comment["start_side"] = side.into();
            }

            comment
        })
        .collect();

    let mut payload = json!({
        "event": review.verdict.api_event(),
        "body": body,
        "comments": comments,
    });
    if let Some(oid) = review.commit_id.map(str::trim).filter(|s| !s.is_empty()) {
        payload["commit_id"] = oid.into();
    }

    payload.to_string()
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
pub(super) fn posted_body(verdict: PrReviewVerdict, body: &str) -> &str {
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
pub(super) fn settle(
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

pub(super) fn partition_comments<'a>(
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
        let valid_start = c.first_line();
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
pub(super) const MAX_REVIEW_BODY: usize = 60_000;

/// The most of them for the reviewer's own words: room is kept for the notes of what was cut and
/// left out.
const MAX_REVIEW_WORDS: usize = MAX_REVIEW_BODY - 1_000;

/// What a review body cut at [`MAX_REVIEW_WORDS`] ends with.
pub(super) const CUT_NOTE: &str = "\n\n(The review goes on past GitHub's limit; the rest is cut.)";

/// `body` and, under it, the comments `folded` out of the review's diff, each a list item
/// naming its file and line, and the commit it was written on when not `commit_id`, the one
/// the review is posted against; at most [`MAX_REVIEW_BODY`] characters. A body too long is
/// cut, and the comments that do not fit are left out whole and counted. Returns the text and
/// how many comments were left out: the last of `folded`.
pub(super) fn append_folded_comments(
    body: &str,
    folded: &[&PrReviewComment],
    commit_id: Option<&str>,
) -> (String, usize) {
    fold_comments(body, folded, commit_id, Naming::Others)
}

/// Which folded comments name the commit they were written on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Naming {
    /// Those written on another commit than the review's.
    Others,
    /// All of them, a comment saved with none naming the review's: for a review posted on
    /// the pull request's head, which may have moved past the commit the lines are on.
    Every,
}

/// [`append_folded_comments`], naming commits as `naming` says.
pub(super) fn fold_comments(
    body: &str,
    folded: &[&PrReviewComment],
    commit_id: Option<&str>,
    naming: Naming,
) -> (String, usize) {
    let trimmed = body.trim();
    let mut text: String = trimmed.chars().take(MAX_REVIEW_WORDS).collect();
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
pub(super) fn folded_line(c: &PrReviewComment, commit_id: Option<&str>, naming: Naming) -> String {
    let path = c.path.trim();
    let mut loc = match c.first_line() {
        Some(start) => format!("{path}:{start}-{}", c.line),
        None => format!("{path}:{}", c.line),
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
pub(super) fn indexes_of(all: &[PrReviewComment], some: &[&PrReviewComment]) -> Vec<usize> {
    some.iter()
        .filter_map(|c| all.iter().position(|a| std::ptr::eq(a, *c)))
        .collect()
}

/// The repository path a diff's `--- ` or `+++ ` header names, `prefix` (`a/` or `b/`) taken
/// off: Git quotes a name with unusual characters in C style, `"b/sp\303\251c.rs"`. A name
/// without the prefix (a diff made with `--no-prefix`) is taken as it is.
pub(crate) fn diff_header_path(raw: &str, prefix: &str) -> String {
    let name = unquote_c_style(raw).unwrap_or_else(|| raw.to_owned());
    name.strip_prefix(prefix)
        .map_or(name.clone(), str::to_owned)
}

/// A name Git quoted in C style, its escapes undone; `None` for a name not quoted.
pub(super) fn unquote_c_style(raw: &str) -> Option<String> {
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
pub(super) fn diff_commentable_hunks(diff: &str) -> HashMap<String, Vec<HunkLines>> {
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

pub(super) fn parse_hunk_header(line: &str) -> Option<(u64, u64, u64, u64)> {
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
