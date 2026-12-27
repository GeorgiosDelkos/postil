//! The routes of a pull request on GitHub, under `/api/pr/`: its diff, checks and comments, marking
//! it ready, merging it, submitting its review, and the engineer's own draft comments on it.

use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wry::http::Method;

use super::Site;
use super::http::{
    Reply, filled, given, json_or_error, not_allowed, not_found, on, parse_body, query_param,
    to_json,
};
use crate::error::{Error, Result};
use crate::github::PrReviewVerdict;
use crate::lane::WorkKind;
use crate::repo::Repo;
use crate::run::pipeline::SubmitPrReviewRequest;

/// Persisted manual draft comments for a PR diff (`<git dir>/postil/pr-reviews/PR<n>.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PrDraftCommentsFile {
    version: u32,
    comments: Vec<crate::github::PrReviewComment>,
}

/// The body of `POST /api/pr/draft-comments`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SavePrDraftCommentsBody {
    number: u64,
    comments: Vec<crate::github::PrReviewComment>,
}

impl Site {
    /// The replies to the routes under `/api/pr/`.
    pub(super) fn respond_pr(
        &self,
        path: &str,
        method: &Method,
        query: &str,
        body: &[u8],
    ) -> Reply {
        match path {
            "/api/pr/submit-review" => on(
                method,
                &Method::POST,
                "POST {\"number\": ..., \"verdict\": ..., ...}",
                || self.submit_pr_review(body),
            ),
            "/api/pr/review" => on(
                method,
                &Method::POST,
                "POST {\"number\": ..., \"head\": \"<commit>\", \"verdict\": ..., \"body\": ..., \"comments\": [...]}, with ?repo=<path>",
                || self.pr_own_review(query, body),
            ),
            "/api/pr/reply" => on(
                method,
                &Method::POST,
                "POST {\"number\": ..., \"comment\": \"<id>\", \"body\": ...}, with ?repo=<path>",
                || self.pr_reply(query, body),
            ),
            "/api/pr/resolve" => on(
                method,
                &Method::POST,
                "POST {\"number\": ..., \"thread\": \"<id>\", \"resolved\": ...}, with ?repo=<path>",
                || self.pr_resolve(query, body),
            ),
            "/api/pr/ready" => on(
                method,
                &Method::POST,
                "POST {\"target\": \"<pr-url-or-number>\", \"repo\"?: \"...\"}",
                || self.pr_mark_ready(body),
            ),
            "/api/pr/merge" => on(
                method,
                &Method::POST,
                "POST {\"number\": ..., \"head\": \"<commit>\", \"method\": \"merge\"}, with ?repo=<path>",
                || self.pr_merge(query, body),
            ),
            "/api/pr/diff" => on(method, &Method::GET, "GET ?number=<n>", || {
                self.pr_diff_detail(query)
            }),
            "/api/pr/checks" => on(method, &Method::GET, "GET ?target=<url-or-number>", || {
                self.pr_checks(query)
            }),
            "/api/pr/comments" => on(method, &Method::GET, "GET ?number=<n>", || {
                self.pr_comments(query)
            }),
            "/api/pr/draft-comments" => match *method {
                Method::GET => json_or_error(self.get_pr_draft_comments(query)),
                Method::POST => json_or_error(self.save_pr_draft_comments(body)),
                Method::DELETE => json_or_error(self.clear_pr_draft_comments(query)),
                _ => not_allowed("GET ?number=<n>, POST, or DELETE ?number=<n>"),
            },
            _ => not_found(),
        }
    }

    fn submit_pr_review(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: SubmitPrReviewRequest = parse_body(body, Error::BadRequest)?;
        let runner = self.runner()?;
        let outcome = runner.submit_pr_review(&request)?;
        self.read_after_review(runner.repo().root(), request.number);

        Ok(to_json(&outcome))
    }

    /// Has the Hub read the pull requests of the repository at `root` again, of which `number` was
    /// just reviewed from here: nobody waits for that review any more, and whether GitHub lets it be merged now is its to say, and the next
    /// sync may be an hour away.
    fn read_after_review(&self, root: &Path, number: u64) {
        let root = root.to_string_lossy();
        self.hub.note_reviewed(&root, number);
        self.hub.sync_repo(&root, self.triages_with_memory());
    }

    /// Replies to `GET /api/pr/diff?number=<n>[&pipeline=<id>]`: the pull request as GitHub
    /// has it now, and, for review `pipeline` of it, the diff that review read in place of
    /// the current one, with `reviewedOid`, the commit it was at. A review is posted against
    /// that commit and folds its comments by that diff (`Runner::submit_pr_review`): the
    /// engineer's comments are placed on the same lines as the review's, though the pull
    /// request moved on since. Without the review's diff and commit (its file is gone), the
    /// current diff, and no `reviewedOid`.
    fn pr_diff_detail(&self, query: &str) -> Result<Vec<u8>> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct PrDiffDetail {
            #[serde(flatten)]
            detail: crate::github::GhPrDetail,
            #[serde(skip_serializing_if = "Option::is_none")]
            reviewed_oid: Option<String>,
        }

        let number = parse_pr_number_query(query)?;
        let (repo, runner) = self.repo_and_runner()?;
        let reviewed = query_param(query, "pipeline")?
            .and_then(|id| runner.pipeline(&id))
            .filter(|p| p.kind == WorkKind::PullRequest && p.number == number)
            .and_then(|p| Some((p.head_oid.clone()?, runner.pr_diff(&p)?)));

        let (gh, search_path) = self.gh()?;
        let (reviewed_oid, diff) = reviewed.map_or((None, None), |(oid, diff)| {
            (Some(oid), Some(diff.to_string()))
        });
        let detail = crate::github::pr_detail(&gh, repo.root(), &search_path, number, diff)?;

        Ok(to_json(&PrDiffDetail {
            detail,
            reviewed_oid,
        }))
    }

    fn pr_checks(&self, query: &str) -> Result<Vec<u8>> {
        let target = filled(query, "target", "<pr-url-or-number>")?;
        let repo = self.repo()?;
        let (gh, search_path) = self.gh()?;
        let checks = crate::github::pr_checks(&gh, repo.root(), &search_path, &target)?;

        Ok(to_json(&checks))
    }

    fn pr_comments(&self, query: &str) -> Result<Vec<u8>> {
        let number = parse_pr_number_query(query)?;
        let repo = self.repo()?;
        let (gh, search_path) = self.gh()?;
        let comments = crate::github::pr_comments(&gh, repo.root(), &search_path, number)?;

        Ok(to_json(&comments))
    }

    fn pr_mark_ready(&self, body: &[u8]) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct PrReadyBody {
            target: String,
            #[serde(default)]
            repo: Option<String>,
        }

        let request: PrReadyBody = parse_body(body, Error::BadRequest)?;
        let target = request.target.trim();
        if target.is_empty() {
            return Err(Error::BadRequest("target must not be empty".to_owned()));
        }

        let repo = match request.repo.as_deref() {
            Some(path) if !path.trim().is_empty() => Arc::new(Repo::open(Path::new(path))?),
            _ => self.repo()?,
        };
        let repo_root = repo.root().to_string_lossy().into_owned();
        let (gh, search_path) = self.gh()?;
        crate::github::pr_ready(&gh, repo.root(), &search_path, target)?;
        self.hub.mark_ready(&repo_root, target);

        // Its thread, Autopilot's or one that pushes to it, offers Merge from now on: its record
        // said a draft. A number is the Hub's item's; with none held, the next fetch tells it.
        let url = if target.contains("/pull/") {
            Some(target.to_owned())
        } else {
            target
                .parse()
                .ok()
                .and_then(|number| {
                    self.hub
                        .find_item(&repo_root, WorkKind::PullRequest, number)
                })
                .map(|item| item.url)
        };
        // A record that cannot be written now is put right by that fetch.
        if let Some(url) = url {
            drop(crate::thread::follow_drafts(&repo, &[(&url, false)], None));
        }

        Ok(to_json(&serde_json::json!({ "ok": true })))
    }

    /// Replies to `POST /api/pr/merge[?repo=<path>]`: merges a pull request the Hub lists, of
    /// the open project or of the followed repository named, at the commit the engineer saw,
    /// once GitHub took it. It is for one that no thread of Postil's merges (`POST
    /// /api/thread/pr/merge`, which also cleans up its worktree); a thread that holds it all
    /// the same is asked first ([`crate::run::Runner::merge_listed_pull_request`]).
    fn pr_merge(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct PrMergeBody {
            number: u64,
            head: String,
            method: crate::github::MergeMethod,
        }

        let request: PrMergeBody = parse_body(body, Error::BadRequest)?;
        let number = request.number;
        let head = request.head.trim();
        let (root, item) = self.shown_pull(query, number, head)?;

        let merge = crate::github::PrMerge {
            url: &item.url,
            method: request.method,
            head: Some(head),
        };
        let landing = self
            .runner_in(query, true)?
            .merge_listed_pull_request(number, &merge)?;
        let merged = crate::run::MergedPull {
            number: Some(number),
            closes_issues: landing.closes_issues,
            was_closed: landing.was_closed,
            issues: &[],
            skip_id: None,
        };
        self.on_pr_merged(&root, &merged);

        Ok(to_json(&serde_json::json!({ "ok": true })))
    }

    /// Replies to `POST /api/pr/review[?repo=<path>]`: posts the engineer's own review of a pull
    /// request the Hub lists, of the open project or of the followed repository named, on the
    /// commit they saw, once GitHub took it.
    fn pr_own_review(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct OwnReviewBody {
            number: u64,
            head: String,
            verdict: PrReviewVerdict,
            body: String,
            comments: Vec<crate::github::PrReviewComment>,
        }

        let request: OwnReviewBody = parse_body(body, Error::BadRequest)?;
        let OwnReviewBody {
            number, verdict, ..
        } = request;
        let head = request.head.trim();
        let (root, _) = self.shown_pull(query, number, head)?;
        self.runner_in(query, true)?
            .post_own_review(&crate::github::PrReviewSubmission {
                number,
                verdict,
                body: &request.body,
                comments: &request.comments,
                commit_id: Some(head),
                diff: None,
            })?;

        // A comment decides nothing, and leaves an earlier approval as it is.
        if verdict != PrReviewVerdict::Comment {
            let review = crate::hub::OwnReview {
                head_oid: head.to_owned(),
                verdict,
                at: crate::usage::now_secs(),
            };
            self.hub
                .set_own_review(&root.to_string_lossy(), number, &review);
        }
        self.read_after_review(&root, number);

        Ok(to_json(&serde_json::json!({ "ok": true })))
    }

    /// Replies to `POST /api/pr/reply[?repo=<path>]`: posts the engineer's reply in the
    /// conversation that comment `comment`, on a line of a pull request the Hub lists, began.
    fn pr_reply(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ReplyBody {
            number: u64,
            comment: String,
            body: String,
        }

        let request: ReplyBody = parse_body(body, Error::BadRequest)?;
        let (root, item) = self.listed_pull(query, request.number)?;
        let (gh, search_path) = self.gh()?;
        let to = (item.number, request.comment.as_str());
        crate::github::conversation::reply(&gh, &root, &search_path, to, &request.body)?;

        Ok(to_json(&serde_json::json!({ "ok": true })))
    }

    /// Replies to `POST /api/pr/resolve[?repo=<path>]`: resolves a conversation on the lines of a
    /// pull request the Hub lists, or opens it again.
    fn pr_resolve(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct ResolveBody {
            number: u64,
            thread: String,
            resolved: bool,
        }

        let request: ResolveBody = parse_body(body, Error::BadRequest)?;
        let (root, _) = self.listed_pull(query, request.number)?;
        let (gh, search_path) = self.gh()?;
        crate::github::conversation::settle_thread(
            &gh,
            &root,
            &search_path,
            (request.number, &request.thread),
            request.resolved,
        )?;

        Ok(to_json(&serde_json::json!({ "ok": true })))
    }

    /// Open pull request `number` as [`Self::listed_pull`] finds it: refused at another commit
    /// than `head`, the one the engineer saw.
    fn shown_pull(
        &self,
        query: &str,
        number: u64,
        head: &str,
    ) -> Result<(PathBuf, crate::hub::HubItem)> {
        if head.is_empty() {
            return Err(Error::BadRequest(
                "head must be the commit you saw".to_owned(),
            ));
        }

        let (root, item) = self.listed_pull(query, number)?;
        if item.head_oid.as_deref() != Some(head) {
            return Err(Error::BadRequest(format!(
                "PR #{number} has other commits than those shown: look at it again first"
            )));
        }

        Ok((root, item))
    }

    /// Open pull request `number` as the Hub lists it, and the root of its repository, the one
    /// `query` names or the open project.
    fn listed_pull(&self, query: &str, number: u64) -> Result<(PathBuf, crate::hub::HubItem)> {
        let root = match query_param(query, "repo")? {
            Some(path) => self.watched_repo(&path)?.root().to_path_buf(),
            None => self.repo()?.root().to_path_buf(),
        };
        let item = self
            .hub
            .find_item(&root.to_string_lossy(), WorkKind::PullRequest, number)
            .ok_or_else(|| {
                Error::BadRequest(format!(
                    "PR #{number} is not among the open pull requests the Hub lists"
                ))
            })?;

        Ok((root, item))
    }

    fn get_pr_draft_comments(&self, query: &str) -> Result<Vec<u8>> {
        let number = parse_pr_number_query(query)?;
        let repo = self.repo()?;
        let path = pr_drafts_file(&repo, number);
        let comments = match load_pr_drafts(&path) {
            crate::files::Stored::Current(comments) => comments,
            crate::files::Stored::Newer => return Err(Error::NewerPrDrafts { number }),
            crate::files::Stored::Nothing => Vec::new(),
        };

        Ok(to_json(&comments))
    }

    fn save_pr_draft_comments(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: SavePrDraftCommentsBody = parse_body(body, Error::BadRequest)?;
        if request.number == 0 {
            return Err(Error::BadRequest("invalid PR number 0".to_owned()));
        }

        let repo = self.repo()?;
        let path = pr_drafts_file(&repo, request.number);
        let _held = hold_pr_drafts(&path, request.number)?;

        let stored = PrDraftCommentsFile {
            version: PR_DRAFTS_VERSION,
            comments: request.comments,
        };
        crate::files::save_json(&path, &stored)
            .map_err(|source| Error::WritePrDrafts { path, source })?;

        Ok(to_json(&stored.comments))
    }

    fn clear_pr_draft_comments(&self, query: &str) -> Result<Vec<u8>> {
        let number = parse_pr_number_query(query)?;
        let repo = self.repo()?;
        let path = pr_drafts_file(&repo, number);
        let _held = hold_pr_drafts(&path, number)?;

        match std::fs::remove_file(&path) {
            Ok(()) => Ok(b"[]".to_vec()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(b"[]".to_vec()),
            Err(source) => Err(Error::WritePrDrafts { path, source }),
        }
    }
}

/// The version [`PrDraftCommentsFile`] is saved at.
const PR_DRAFTS_VERSION: u32 = 2;

/// The draft comments saved at `path`, when the file is at [`PR_DRAFTS_VERSION`].
fn load_pr_drafts(path: &Path) -> crate::files::Stored<Vec<crate::github::PrReviewComment>> {
    use crate::files::{Stored, load_versioned};
    match load_versioned::<PrDraftCommentsFile>(path, PR_DRAFTS_VERSION) {
        Stored::Current(stored) => Stored::Current(stored.comments),
        Stored::Newer => Stored::Newer,
        Stored::Nothing => Stored::Nothing,
    }
}

/// Locks the draft comments on pull request `number`, at `path`, for a change to them, until the
/// file it returns is dropped. Refused when a newer Postil saved them: this one could not read
/// back what it would write over.
fn hold_pr_drafts(path: &Path, number: u64) -> Result<File> {
    let held = crate::files::lock(&path.with_extension("lock")).map_err(|error| match error {
        TryLockError::WouldBlock => Error::RecordLocked {
            record: crate::error::Record::PrDrafts,
            path: path.to_owned(),
            seconds: crate::files::LOCK_WAIT.as_secs(),
        },
        TryLockError::Error(source) => Error::WritePrDrafts {
            path: path.to_owned(),
            source,
        },
    })?;
    if crate::files::is_newer_version(path, PR_DRAFTS_VERSION) {
        return Err(Error::NewerPrDrafts { number });
    }

    Ok(held)
}

/// Where the draft comments on pull request `number` are saved.
fn pr_drafts_file(repo: &Repo, number: u64) -> PathBuf {
    repo.postil_dir()
        .join("pr-reviews")
        .join(format!("PR{number}.json"))
}

pub(super) fn parse_pr_number_query(query: &str) -> Result<u64> {
    let raw = given(query, "number", "<pull-request-number>")?;
    raw.trim()
        .parse::<u64>()
        .ok()
        .filter(|&n| n >= 1)
        .ok_or_else(|| Error::BadRequest(format!("invalid PR number {raw:?}")))
}
