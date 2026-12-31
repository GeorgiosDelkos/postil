//! The part of [`Site`] that answers the routes of the Hub, Autopilot's view and pause, the
//! lanes' pipelines and the work they leave: `/api/hub`, `/api/autopilot`, `/api/lane`,
//! `/api/lanes`, `/api/pipelines` and `/api/work`, with the bodies they read.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wry::http::Method;

use super::Site;
use super::http::{Reply, filled, not_found, on, parse_body, query_value, to_json};
use super::pr_routes::parse_pr_number_query;
use crate::error::{Error, Result};
use crate::github::NewRepo;
use crate::github::compare::Since;
use crate::hub::CheckedOut;
use crate::lane::{self, Lane, WorkKind};
use crate::repo::Repo;
use crate::run::pipeline::{
    ApproveGateRequest, EditPlanRequest, IssueWords, PipelineRun, ReviseGateRequest,
    StartPipelineRequest,
};
use crate::settings::Settings;

/// Most bytes of a pull request's diff the page is sent ([`Site::hub_pull_diff`]).
const MAX_PULL_DIFF_BYTES: usize = 1024 * 1024;

/// A pipeline as `/api/pipelines` gives it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PagePipeline<'a> {
    /// Without what was said on its issue, which is long and which the page does not show.
    #[serde(flatten)]
    pipeline: Cow<'a, PipelineRun>,
    /// Another Postil process holds it, at work or waiting for the engineer: nothing here can
    /// stop, answer or retry it. Not named as the Hub's `runsElsewhere`, with which the page
    /// shows no more than a summary of it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    in_other_window: bool,
}

/// `pipeline` as the page is sent it ([`PagePipeline`]).
fn for_page(pipeline: &PipelineRun) -> Cow<'_, PipelineRun> {
    if pipeline.talk.is_none() {
        return Cow::Borrowed(pipeline);
    }
    let mut shown = pipeline.clone();
    shown.talk = None;

    Cow::Owned(shown)
}

/// The body of `POST /api/lane/retry` and `/api/lane/plan/skip-judge`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RetryPipelineBody {
    pipeline: String,
}

/// The body of `POST /api/work/delete`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct DeleteWorkBody {
    id: String,
    /// What the page told the engineer is only in the thread's worktree, which they delete all
    /// the same ([`Runner::tell_only_here`]).
    seen: Option<Vec<String>>,
}

/// The body of `POST /api/hub/repos`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HubRepoRequest {
    action: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    selected: Option<bool>,
}

/// The body of `POST /api/hub/publish`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HubPublishRequest {
    /// The open project's root, as the page asked: another opened since is not put on GitHub.
    root: PathBuf,
    name: String,
    public: bool,
    /// What the page said is pushed.
    shown: CheckedOut,
}

/// The reply of `POST /api/hub/publish`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HubPublishReply {
    url: Option<String>,
    push_error: Option<String>,
}

fn default_true() -> bool {
    true
}

/// The body of `POST /api/hub/evaluate`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HubEvaluateRequest {
    repo: String,
    kind: WorkKind,
    number: u64,
    /// When `true` (default, manual Re-evaluate click), refreshes team memory synchronously and
    /// forces a fresh background AI evaluation. When `false` (automatic check on opening an
    /// issue), only queues a background AI evaluation if the cached one is missing or stale.
    #[serde(default = "default_true")]
    force: bool,
}

/// The body of `POST /api/hub/issues/close`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct HubCloseIssueRequest {
    repo: String,
    number: u64,
    #[serde(default)]
    comment: String,
    #[serde(default)]
    reason: crate::github::IssueCloseReason,
}

/// The reply of `POST /api/hub/issues/close`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct HubCloseIssueReply {
    closed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    comment_error: Option<String>,
    hub: crate::hub::HubView,
}

impl Site {
    /// The replies to this file's routes and `pr_routes.rs`'s, and 404 for any other path:
    /// [`Site::respond`] sends here every path that is none of its own.
    pub(super) fn respond_hub_or_lane(
        &self,
        path: &str,
        method: &Method,
        query: &str,
        body: &[u8],
    ) -> Reply {
        if path == "/api/hub" || path.starts_with("/api/hub/") {
            self.respond_hub(path, method, query, body)
        } else if path == "/api/autopilot" || path.starts_with("/api/autopilot/") {
            self.respond_autopilot(path, method, body)
        } else if path.starts_with("/api/pr/") {
            self.respond_pr(path, method, query, body)
        } else {
            self.respond_lane(path, method, query, body)
        }
    }

    fn autopilot_view(&self) -> crate::autopilot::AutopilotView {
        let settings = self.current_settings();
        let enabled = settings.autopilot().enabled;
        let (running, _) = self.running_pipeline_counts();
        let mut view = self.autopilot.view(enabled, running);
        // Said as a disk hold is: only while Autopilot runs.
        if enabled && !view.paused {
            let limit = settings.autopilot().daily_launch_limit;
            view.daily_hold = limit.and_then(|limit| self.autopilot.daily_hold(limit));
            view.catch_up_held = self.catch_up_held();
        }

        view
    }

    fn respond_autopilot(&self, path: &str, method: &Method, body: &[u8]) -> Reply {
        match path {
            "/api/autopilot" => on(method, &Method::GET, "GET", || {
                Ok(to_json(&self.autopilot_view()))
            }),
            "/api/autopilot/pause" => on(
                method,
                &Method::POST,
                "POST {\"paused\": true|false}",
                || self.autopilot_set_paused(body),
            ),
            _ => not_found(),
        }
    }

    fn autopilot_set_paused(&self, body: &[u8]) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct PauseRequest {
            paused: bool,
        }

        let req: PauseRequest = parse_body(body, Error::BadRequest)?;
        self.autopilot.set_paused(req.paused);

        // What waits is retried on the scheduler's thread, not here: a launch under way holds
        // the Autopilot lock while `gh` fetches, and this request would wait for it.
        if !req.paused {
            self.wake_for_pending();
        }

        (self.signals.hub)();

        Ok(to_json(&self.autopilot_view()))
    }

    /// Whether a run or a plan with `settings` reads team memory: it is on, or on by itself
    /// while `hippius-mem` is ready.
    pub(super) fn uses_memory(&self, settings: &Settings) -> bool {
        settings.team_memory().resolve(self.memory.is_ready())
    }

    /// Whether the Hub's triage reads team memory: the settings triage on their own, and
    /// [`Site::uses_memory`].
    pub(super) fn triages_with_memory(&self) -> bool {
        let settings = self.current_settings();
        // Asked even with triage off: the first question starts the check of `hippius-mem`.
        let uses_memory = self.uses_memory(&settings);

        settings.lanes().auto_triage && uses_memory
    }

    pub(super) fn attach_hub_pipelines(&self, items: &mut [crate::hub::HubItem]) {
        // Keyed by the repository's root, which is canonical as git prints it, as is the path
        // the Hub lists a repository by: neither is resolved again on every reply.
        let live_by_repo: std::collections::HashMap<_, _> = self
            .live_runners()
            .into_iter()
            .map(|(root, runner)| {
                let root = root.to_string_lossy().into_owned();
                (root, runner.best_hub_pipelines())
            })
            .collect();
        let open_repo = self.repo().ok();
        crate::hub::attach_pipelines_with_repos(items, &live_by_repo, |path| {
            if let Some(repo) = &open_repo
                && repo.root() == Path::new(path)
            {
                return Some(Arc::clone(repo));
            }
            self.hub.cached_repo(path)
        });
    }

    /// Returns the PR label and state (`open` vs `merged`) if issue `(repo_path, number)` already
    /// has an open or merged pull request — checking Hub's open PRs and local pipelines/threads
    /// independently so unsynced repos, past-the-end issues, and shadowed older pipelines are all
    /// caught.
    pub(super) fn open_pr_for_issue(&self, repo_path: &str, number: u64) -> Option<IssuePrBlock> {
        if let Some(pr) = self.hub.linked_pr_for_issue(repo_path, number) {
            return Some(IssuePrBlock {
                label: format!("PR #{}", pr.number),
                merged: false,
            });
        }

        let repo = self
            .repo()
            .ok()
            .filter(|open| open.root() == Path::new(repo_path))
            .or_else(|| self.hub.cached_repo(repo_path))
            .or_else(|| Repo::open(Path::new(repo_path)).ok().map(Arc::new))?;
        let live_ids: Vec<String> = self.live_runner_at(repo.root()).map_or_default(|runner| {
            runner.with_pipelines(|list| {
                list.iter()
                    .filter(|p| p.kind == WorkKind::Issue && p.number == number)
                    .map(|p| p.id.clone())
                    .collect()
            })
        });
        let pr = crate::hub::local_open_pr_for_issue(&repo, number, &live_ids)?;
        let label = pr
            .url
            .rsplit("/pull/")
            .next()
            .and_then(|tail| tail.split(['?', '#', '/']).next())
            .and_then(|digits| digits.parse::<u64>().ok())
            .map_or_else(|| "a pull request".to_owned(), |n| format!("PR #{n}"));

        Some(IssuePrBlock {
            label,
            merged: pr.state == crate::thread::PullState::Merged,
        })
    }

    /// Refuses work on issue `number` of `repo_path` that has a pull request already
    /// ([`Site::open_pr_for_issue`]); `instead_of` is what was asked for.
    pub(super) fn refuse_if_issue_has_pr(
        &self,
        repo_path: &str,
        number: u64,
        instead_of: &str,
    ) -> Result<()> {
        let Some(pr) = self.open_pr_for_issue(repo_path, number) else {
            return Ok(());
        };

        Err(Error::BadRequest(format!(
            "issue #{number} already has {} {}; review or update that PR instead of {instead_of}",
            pr.label,
            pr.verb()
        )))
    }

    pub(super) fn hub_view(&self) -> crate::hub::HubView {
        let mut view = self.hub.view();
        self.attach_hub_pipelines(&mut view.items);
        self.issue_eval.stamp_items(&mut view.items);
        view.pipelines_not_saved = self
            .live_runners()
            .into_iter()
            .filter_map(|(_, runner)| runner.pipelines_not_saved())
            .collect();

        view
    }

    /// Replies to `/api/hub` and `/api/hub/*`.
    fn respond_hub(&self, path: &str, method: &Method, query: &str, body: &[u8]) -> Reply {
        match path {
            "/api/hub" => on(method, &Method::GET, "GET", || {
                Ok(to_json(&self.hub_view()))
            }),
            "/api/hub/repos" => on(
                method,
                &Method::POST,
                "POST {\"action\": \"add\"|\"remove\"|\"select\"|\"selectAll\", ...}",
                || self.hub_repos(body),
            ),
            "/api/hub/publish" => on(
                method,
                &Method::POST,
                "POST {\"root\": ..., \"name\": ..., \"public\": ..., \"shown\": ...}",
                || self.hub_publish(body),
            ),
            "/api/hub/sync" => on(method, &Method::POST, "POST with no body", || {
                self.hub.sync_all(self.triages_with_memory());

                Ok(to_json(&self.hub_view()))
            }),
            "/api/hub/evaluate" => on(
                method,
                &Method::POST,
                "POST {\"repo\": ..., \"kind\": ..., \"number\": ...}",
                || self.hub_evaluate(body),
            ),
            "/api/hub/pull/diff" => on(
                method,
                &Method::GET,
                "GET ?repo=<path>&number=<pull request>",
                || self.hub_pull_diff(query),
            ),
            "/api/hub/pull/since" => on(
                method,
                &Method::GET,
                "GET ?repo=<path>&number=<pull request>&from=<commit>&head=<commit>",
                || self.hub_pull_since(query),
            ),
            "/api/hub/pull/image" => self.respond_pull_image(method, query),
            "/api/hub/pull/comments" => on(
                method,
                &Method::GET,
                "GET ?repo=<path>&number=<pull request>",
                || self.hub_pull_comments(query),
            ),
            "/api/hub/issue/comments" => on(
                method,
                &Method::GET,
                "GET ?repo=<path>&number=<issue>",
                || self.hub_issue_comments(query),
            ),
            "/api/hub/pull/check-log" => on(
                method,
                &Method::GET,
                "GET ?repo=<path>&number=<pull request>&job=<id>",
                || self.hub_pull_check_log(query),
            ),
            "/api/hub/issues" => on(
                method,
                &Method::POST,
                "POST {\"repo\": ..., \"context\": ..., \"labels\": [...]}",
                || self.hub_write_issue(body),
            ),
            "/api/hub/issues/drafts" => {
                on(method, &Method::GET, "GET", || Ok(self.hub_issue_drafts()))
            }
            "/api/hub/issues/draft" => on(method, &Method::GET, "GET ?id=<issue draft>", || {
                self.hub_issue_draft(query)
            }),
            "/api/hub/issues/draft/stop" => on(method, &Method::POST, "POST {\"id\": ...}", || {
                self.hub_stop_issue_draft(body)
            }),
            "/api/hub/issues/close" => on(
                method,
                &Method::POST,
                "POST {\"repo\": ..., \"number\": ..., \"comment\"?: ..., \"reason\"?: \"completed\"|\"not_planned\"}",
                || self.hub_close_issue(body),
            ),
            "/api/hub/events/read" => on(
                method,
                &Method::POST,
                "POST {\"id\": \"...\" | null}",
                || self.hub_mark_events_read(body),
            ),
            "/api/hub/badge" => on(method, &Method::GET, "GET", || {
                Ok(to_json(&serde_json::json!({
                    "unreadEvents": self.hub.unread_events(),
                    "openItems": self.hub.open_item_count(),
                })))
            }),
            _ => not_found(),
        }
    }

    fn hub_mark_events_read(&self, body: &[u8]) -> Result<Vec<u8>> {
        #[derive(Deserialize, Default)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct MarkReadRequest {
            #[serde(default)]
            id: Option<String>,
        }

        let req: MarkReadRequest = if body.is_empty() {
            MarkReadRequest::default()
        } else {
            parse_body(body, Error::BadRequest)?
        };
        self.hub.mark_events_read(req.id.as_deref());

        Ok(to_json(&self.hub_view()))
    }

    fn hub_repos(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: HubRepoRequest = parse_body(body, Error::BadRequest)?;
        let path = |to: &str| {
            request
                .path
                .as_deref()
                .ok_or_else(|| Error::BadRequest(format!("expected path to {to}")))
        };

        let selected = request.selected.unwrap_or(true);
        match request.action.as_str() {
            "add" => {
                let path = path("monitor")?;
                if path.trim().is_empty() {
                    return Err(Error::BadRequest("expected path to monitor".to_owned()));
                }

                let use_memory = self.triages_with_memory();
                let repo = Repo::open(Path::new(path))?;
                self.add_project(repo.root())?;
                self.hub.add_repo(repo.root(), use_memory)?;
            }
            "remove" => {
                self.remove_recent(path("remove")?)?;
            }
            "select" => self.hub.set_selected(path("select")?, selected),
            "selectAll" => self.hub.set_all_selected(selected),
            other => {
                return Err(Error::BadRequest(format!(
                    "unknown hub action {other:?}: expected add, remove, select, or selectAll"
                )));
            }
        }

        Ok(to_json(&self.hub_view()))
    }

    /// Puts the open project, which has no remote, on GitHub ([`HubManager::publish_repo`]).
    ///
    /// [`HubManager::publish_repo`]: crate::hub::HubManager::publish_repo
    fn hub_publish(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: HubPublishRequest = parse_body(body, Error::BadRequest)?;
        let repo = self.repo()?;
        if repo.root() != request.root {
            return Err(Error::ProjectChanged);
        }

        let new = NewRepo {
            name: request.name.trim(),
            public: request.public,
        };
        // Before anything is made: a list that cannot be saved is no reason to stop after.
        self.add_project(repo.root())?;
        let outcome =
            self.hub
                .publish_repo(&repo, &new, &request.shown, self.triages_with_memory())?;

        Ok(to_json(&HubPublishReply {
            url: outcome.url,
            push_error: outcome.push_error,
        }))
    }

    fn hub_evaluate(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: HubEvaluateRequest = parse_body(body, Error::BadRequest)?;
        let (mut item, forced_agent) = if request.force {
            // Fail fast before mutating cache or recalling memory when closing or unconfigured.
            let settings = self.current_settings();
            let agent = self.require_forced_eval_agent(&settings)?;
            let use_memory = self.uses_memory(&settings);
            let item =
                self.hub
                    .evaluate_item(&request.repo, request.kind, request.number, use_memory)?;
            (item, Some(agent))
        } else {
            let item = self
                .hub
                .find_item(&request.repo, request.kind, request.number)
                .ok_or_else(|| {
                    Error::BadRequest(format!(
                        "item #{} not found in {}",
                        request.number, request.repo
                    ))
                })?;
            (item, None)
        };
        self.attach_hub_pipelines(std::slice::from_mut(&mut item));

        let queued = self.request_issue_evaluation(&item, forced_agent);
        self.issue_eval.stamp_items(std::slice::from_mut(&mut item));
        if queued {
            item.ai_evaluating = true;
            item.ai_eval_error = None;
        }

        Ok(to_json(&item))
    }

    /// Replies to `GET /api/hub/pull/diff?repo=<path>&number=<n>`: the diff of an open pull
    /// request of any repository the Hub lists, as GitHub has it now, for the page to show what
    /// the pull request changes. Of a long one its start, up to a whole file, with `cut` how
    /// many files are left out. `head` is the commit it is of, which the Hub may not know yet.
    fn hub_pull_diff(&self, query: &str) -> Result<Vec<u8>> {
        #[derive(Serialize)]
        struct PullDiff<'a> {
            diff: &'a str,
            cut: usize,
            head: Option<&'a str>,
        }

        let item = self.asked_pull(query)?;
        let (gh, search_path) = self.gh()?;
        let root = Path::new(&item.repo_path);
        let known = item.head_oid.clone();
        let (diff, head) =
            crate::github::pr_diff_and_head(&gh, root, &search_path, (item.number, known))?;
        // A review of commits the Hub does not know yet is refused: it reads GitHub now.
        if head != item.head_oid {
            self.hub
                .sync_repo(&item.repo_path, self.triages_with_memory());
        }

        let (diff, cut) = whole_files(&diff);

        Ok(to_json(&PullDiff {
            diff,
            cut,
            head: head.as_deref(),
        }))
    }

    /// Replies to `GET /api/hub/pull/since?repo=<path>&number=<n>&from=<commit>&head=<commit>`:
    /// what came to an open pull request of any repository the Hub lists between two commits of
    /// it, the one its reviewer read and the one shown, cut as [`Self::hub_pull_diff`] is.
    /// `replaced` when the first is no part of the second any more; `hasMerge` when another branch
    /// was merged in between, and `diff` is all the pull request changed at the first.
    fn hub_pull_since(&self, query: &str) -> Result<Vec<u8>> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct PullSince<'a> {
            replaced: bool,
            has_merge: bool,
            diff: &'a str,
            cut: usize,
        }

        let item = self.asked_pull(query)?;
        let from = filled(query, "from", "<commit>")?;
        let head = filled(query, "head", "<commit>")?;
        let (gh, search_path) = self.gh()?;
        let root = Path::new(&item.repo_path);
        let base = item.base_ref.as_deref().ok_or_else(|| {
            Error::BadRequest(format!("the base branch of #{} is not known", item.number))
        })?;
        let commits = (base, from.as_str(), head.as_str());
        let since = crate::github::compare::changed_since(&gh, root, &search_path, commits)?;
        let (diff, cut) = match &since {
            Since::Replaced => ("", 0),
            Since::Added(diff) | Since::Merged(diff) => whole_files(diff),
        };

        Ok(to_json(&PullSince {
            replaced: matches!(since, Since::Replaced),
            has_merge: matches!(since, Since::Merged(_)),
            diff,
            cut,
        }))
    }

    /// Replies to `GET /api/hub/pull/comments?repo=<path>&number=<n>`: what was said on GitHub of
    /// an open pull request of any repository the Hub lists, and where its reviews stand, for the
    /// page to show its reviewer.
    fn hub_pull_comments(&self, query: &str) -> Result<Vec<u8>> {
        let item = self.asked_pull(query)?;
        let (gh, search_path) = self.gh()?;
        let root = Path::new(&item.repo_path);
        let talk = crate::github::pr_talk(&gh, root, &search_path, item.number)?;

        Ok(to_json(&talk))
    }

    /// Replies to `GET /api/hub/issue/comments?repo=<path>&number=<n>`: what was said on GitHub of
    /// an open issue of any repository the Hub lists, as [`Self::hub_pull_comments`] gives it.
    fn hub_issue_comments(&self, query: &str) -> Result<Vec<u8>> {
        let item = self.asked_item(query, WorkKind::Issue)?;
        let (gh, search_path) = self.gh()?;
        let root = Path::new(&item.repo_path);
        let comments = crate::github::issue_comments(&gh, root, &search_path, item.number)?;

        Ok(to_json(&crate::github::GhPrTalk {
            comments,
            ..Default::default()
        }))
    }

    /// Replies to `GET /api/hub/pull/check-log?repo=<path>&number=<n>&job=<id>`: the log of one
    /// of the pull request's checks, a GitHub Actions job, without the runner's cleanup.
    fn hub_pull_check_log(&self, query: &str) -> Result<Vec<u8>> {
        #[derive(Serialize)]
        struct CheckLog {
            log: String,
        }

        let item = self.asked_pull(query)?;
        let asked = filled(query, "job", "<id>")?;
        let job = item
            .checks
            .iter()
            .filter_map(|check| crate::github::extract_actions_job_id(&check.details_url))
            .find(|job| job.to_string() == asked)
            .ok_or_else(|| {
                Error::BadRequest(format!("job {asked} is no check of #{}", item.number))
            })?;
        let (gh, search_path) = self.gh()?;
        let root = Path::new(&item.repo_path);
        let log = crate::github::job_log(&gh, root, &search_path, job)?;

        Ok(to_json(&CheckLog { log }))
    }

    /// The pull request of the Hub that `query` names, as `repo=<path>&number=<n>`.
    pub(super) fn asked_pull(&self, query: &str) -> Result<crate::hub::HubItem> {
        self.asked_item(query, WorkKind::PullRequest)
    }

    /// The item of `kind` of the Hub that `query` names, as `repo=<path>&number=<n>`.
    fn asked_item(&self, query: &str, kind: WorkKind) -> Result<crate::hub::HubItem> {
        let repo_path = filled(query, "repo", "<path>")?;
        let number = parse_pr_number_query(query)?;
        let what = match kind {
            WorkKind::Issue => "issue",
            WorkKind::PullRequest => "pull request",
        };

        self.hub
            .find_item(&repo_path, kind, number)
            .ok_or_else(|| Error::BadRequest(format!("{what} #{number} not found in {repo_path}")))
    }

    fn hub_close_issue(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: HubCloseIssueRequest = parse_body(body, Error::BadRequest)?;
        let repo = self
            .hub
            .cached_repo(&request.repo)
            .or_else(|| Repo::open(Path::new(&request.repo)).ok().map(Arc::new));
        let active = |p: &PipelineRun| {
            p.kind == WorkKind::Issue && p.number == request.number && p.status.is_active()
        };
        let active_pipe = repo.as_deref().and_then(|repo| {
            self.live_runner_at(repo.root())
                .and_then(|runner| {
                    runner.with_pipelines(|list| {
                        list.iter().find(|p| active(p)).map(|p| p.id.clone())
                    })
                })
                .or_else(|| {
                    crate::run::pipeline::read_pipelines_summary(&repo.pipelines_file())
                        .into_iter()
                        .find(active)
                        .map(|p| p.id)
                })
        });
        if let Some(pipe_id) = active_pipe {
            return Err(Error::BadRequest(format!(
                "issue #{} has active pipeline {pipe_id} running; stop or discard it before closing",
                request.number
            )));
        }

        let outcome = self.hub.close_issue(
            &request.repo,
            request.number,
            request.reason,
            &request.comment,
        )?;

        self.issue_eval
            .clear_item(&request.repo, WorkKind::Issue, request.number);

        let repo_root = repo
            .as_deref()
            .map_or_else(|| Path::new(&request.repo), Repo::root);
        if let Some(runner) = self.live_runner_at(repo_root) {
            runner.retire_for_closed_pr_or_issues(None, &[request.number]);
        }

        if self.retire_plans(repo_root, &[request.number]) > 0 {
            (self.signals.hub)();
        }

        Ok(to_json(&HubCloseIssueReply {
            closed: true,
            comment_url: outcome.comment_url,
            comment_error: outcome.comment_error,
            hub: self.hub_view(),
        }))
    }

    /// Replies to `/api/lanes/preview`, `/api/pipelines`, `/api/lane/*` and `/api/work/*`.
    fn respond_lane(&self, path: &str, method: &Method, query: &str, body: &[u8]) -> Reply {
        match path {
            "/api/lanes/preview" => on(
                method,
                &Method::GET,
                "GET ?lane=easy|middle|hard&kind=issue|pullRequest",
                || self.lane_preview(query),
            ),
            // Each of these takes `?repo=<path>` to act in that repository's runner, open or
            // in the background, without switching the open project (issues #301, #302).
            "/api/pipelines" => on(method, &Method::GET, "GET", || {
                let runner = self.runner_in(query, true)?;
                runner.follow_pipelines();

                Ok(runner.with_pipelines(|list| {
                    let shown: Vec<_> = list
                        .iter()
                        .map(|&pipeline| PagePipeline {
                            pipeline: for_page(pipeline),
                            in_other_window: runner.is_held_elsewhere(pipeline),
                        })
                        .collect();

                    to_json(&shown)
                }))
            }),
            "/api/lane/start" => on(
                method,
                &Method::POST,
                "POST {\"lane\": ..., \"kind\": ..., \"number\": ..., \"title\": ...}",
                || self.start_lane(query, body),
            ),
            "/api/lane/resolve-conflicts" => on(
                method,
                &Method::POST,
                "POST {\"kind\": \"pullRequest\", \"number\": ..., \"title\": ...}",
                || self.resolve_conflicts(query, body),
            ),
            "/api/lane/gate/approve" => on(
                method,
                &Method::POST,
                "POST {\"pipeline\": \"R1\", ...}",
                || self.approve_lane_gate(query, body),
            ),
            "/api/lane/gate/revise" => on(
                method,
                &Method::POST,
                "POST {\"pipeline\": \"R1\", \"feedback\": ...}",
                || self.revise_lane_gate(query, body),
            ),
            "/api/lane/gate/discard" => on(
                method,
                &Method::POST,
                "POST {\"pipeline\": \"R1\", \"repo\": \"...\"}",
                || self.discard_lane_gate(body),
            ),
            "/api/lane/plan/edit" => on(
                method,
                &Method::POST,
                "POST {\"pipeline\": \"R1\", \"was\": {...}, \"plan\": {...}}",
                || self.edit_lane_plan(query, body),
            ),
            "/api/lane/plan/skip-judge" => {
                on(method, &Method::POST, "POST {\"pipeline\": \"R1\"}", || {
                    self.skip_lane_judge(query, body)
                })
            }
            "/api/lane/retry" => on(method, &Method::POST, "POST {\"pipeline\": \"R1\"}", || {
                self.retry_lane(query, body)
            }),
            "/api/work/delete" => on(method, &Method::POST, "POST {\"id\": \"R1\"}", || {
                self.delete_work_item(body)
            }),
            "/api/work/clear-done" => on(method, &Method::POST, "POST with no body", || {
                self.clear_done_work()
            }),
            _ => not_found(),
        }
    }

    fn lane_preview(&self, query: &str) -> Result<Vec<u8>> {
        let lane = match query_value(query, "lane").as_deref() {
            Some("easy") => Lane::Easy,
            Some("middle") => Lane::Middle,
            Some("hard") => Lane::Hard,
            other => {
                return Err(Error::BadRequest(format!(
                    "lane={other:?}: expected easy, middle, or hard"
                )));
            }
        };

        let kind = match query_value(query, "kind").as_deref() {
            Some("issue") => WorkKind::Issue,
            Some("pullRequest") => WorkKind::PullRequest,
            other => {
                return Err(Error::BadRequest(format!(
                    "kind={other:?}: expected issue or pullRequest"
                )));
            }
        };

        let writable_pr = matches!(
            query_value(query, "writablePr").as_deref(),
            Some("1" | "true")
        );
        let stage_kind = if kind == WorkKind::PullRequest && writable_pr {
            WorkKind::Issue
        } else {
            kind
        };

        // A review of a pull request Postil opened prefers agents other than those that wrote
        // it, as its start does ([`crate::run::Runner::pr_authors`]).
        let url = query_value(query, "url").unwrap_or_default();
        let authors = query_value(query, "number")
            .and_then(|number| number.parse::<u64>().ok())
            .filter(|_| stage_kind == WorkKind::PullRequest)
            .and_then(|number| Some(self.runner().ok()?.pr_authors(number, &url)))
            .unwrap_or_default();

        let settings = self.current_settings();
        let search_path = self.agents.wait();
        let installed =
            |choice: &crate::agents::AgentChoice| crate::agents::is_installed(choice, &search_path);
        let stages =
            lane::resolve_review_stages(&settings, lane, stage_kind, &authors, &installed)?;

        Ok(to_json(&serde_json::json!({
            "lane": lane,
            "kind": kind,
            "hardHumanGate": settings.lanes().hard_human_gate,
            "stages": stages,
            "authors": authors.into_iter().map(|author| author.name).collect::<Vec<_>>(),
        })))
    }

    /// The reply to `POST /api/lane/start`: starts the lane in the open project's runner or,
    /// with `?repo=<path>`, in that repository's, made in the background when none is live
    /// (issue #301). The open project stays as it is; that runner's limits on agents and
    /// worktrees apply, and Autopilot counts the run among every live runner's.
    fn start_lane(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let mut request: StartPipelineRequest = parse_body(body, Error::BadRequest)?;
        let settings = self.current_settings();
        let use_memory = self.uses_memory(&settings);

        // The runner's own repository, so the item is looked up where it starts.
        let runner = self.runner_in(query, true)?;
        let repo_root = runner.repo().root().to_string_lossy().into_owned();
        if request.kind == WorkKind::Issue {
            self.refuse_if_issue_has_pr(
                &repo_root,
                request.number,
                "starting a new implementation",
            )?;
        }

        self.fill_start_request(&mut request, &repo_root, use_memory);

        let pipeline = runner.start_pipeline(request, &settings)?;

        Ok(to_json(&pipeline))
    }

    /// The reply to `POST /api/lane/resolve-conflicts`: resolves the conflicts of the pull
    /// request the body names, as a start request does, with the least that does it
    /// ([`crate::run::Runner::resolve_conflicts`]). Answers `{"followUp": {...}}` when the
    /// thread that holds the pull request was asked, and `{"pipeline": {...}}` when a run of
    /// one stage started for it.
    fn resolve_conflicts(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let mut request: StartPipelineRequest = parse_body(body, Error::BadRequest)?;
        let settings = self.current_settings();
        let use_memory = self.uses_memory(&settings);
        let runner = self.runner_in(query, true)?;
        let repo_root = runner.repo().root().to_string_lossy().into_owned();
        self.fill_start_request(&mut request, &repo_root, use_memory);

        let started = runner.resolve_conflicts(request, &settings)?;

        Ok(to_json(&started))
    }

    /// Fills in from the Hub's cached item what a start request left out (the page sends only
    /// what it shows), and for a CI fix, what the Hub read of the failure (`ci_context`). Leaves
    /// it no memories unless `use_memory`.
    pub(super) fn fill_start_request(
        &self,
        request: &mut StartPipelineRequest,
        root: &str,
        use_memory: bool,
    ) {
        let item = self.hub.find_item(root, request.kind, request.number);
        // The Hub's evaluation of this item, from the Hub's own copy of it: a request cannot
        // say what it is, nor pass off another item's or one the item has outgrown.
        request.evaluation = item.as_ref().and_then(crate::hub::eval::evaluation_note);
        let words = item
            .as_ref()
            .filter(|item| item.kind == WorkKind::Issue)
            .map(|item| (item.title.clone(), item.body.clone()));

        // A run that pushes to a pull request is told its CI failure as the Hub last read it;
        // a request cannot say what it is (`ci_context` is the server's).
        let cached = item.filter(|_| request.body.is_empty() || request.writable_pr);
        if request.writable_pr
            && let Some(cached) = &cached
        {
            request.ci_context = super::autopilot::ci_context_for(
                cached,
                cached.ci_failure_excerpt.as_deref(),
                request.head_oid.as_deref(),
            );
            request.ci_context_head.clone_from(&cached.head_oid);
        }

        // Hydrate body/labels/memories from Hub cache when the caller passes only minimal fields.
        if request.body.is_empty()
            && let Some(cached) = cached
        {
            request.body = cached.body;
            if request.url.is_empty() {
                request.url = cached.url;
            }

            if request.labels.is_empty() {
                request.labels = cached.labels;
            }

            if use_memory && request.memories.is_empty() {
                request.memories = cached.memories;
            }

            if request.base_branch.is_none() {
                request.base_branch = cached.base_ref;
            }

            if request.head_branch.is_none() {
                request.head_branch = cached.head_ref;
            }

            if request.head_oid.is_none() {
                request.head_oid = cached.head_oid;
            }

            if request.is_draft.is_none() && request.kind == WorkKind::PullRequest {
                request.is_draft = Some(cached.is_draft);
            }
        }

        request.issue_words = words.map(|(title, body)| IssueWords {
            title: Some(title).filter(|title| *title != request.title),
            body: Some(body).filter(|body| *body != request.body),
        });

        if !use_memory {
            request.memories.clear();
        }
    }

    /// The reply to `POST /api/lane/gate/approve`, in the repository `?repo=` names when it
    /// names one: a gate waits in its repository's runner, which a restart makes again
    /// from the pipelines file, so it is made when none is live.
    fn approve_lane_gate(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let request: ApproveGateRequest = parse_body(body, Error::BadRequest)?;
        let pipeline = self
            .runner_in(query, true)?
            .approve_pipeline_gate(request)?;
        Ok(to_json(&pipeline))
    }

    fn revise_lane_gate(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let request: ReviseGateRequest = parse_body(body, Error::BadRequest)?;
        let pipeline = self
            .runner_in(query, true)?
            .revise_pipeline_gate(&request)?;
        Ok(to_json(&pipeline))
    }

    /// The reply to `POST /api/lane/plan/edit`: the pipeline with the plan in the body in place
    /// of its own.
    fn edit_lane_plan(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let request: EditPlanRequest = parse_body(body, Error::BadRequest)?;
        let pipeline = self.runner_in(query, true)?.edit_pipeline_plan(request)?;

        Ok(to_json(&pipeline))
    }

    /// The reply to `POST /api/lane/plan/skip-judge`: the pipeline in the body, which ended at
    /// its plan's judge, now at its Plan Gate.
    fn skip_lane_judge(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let request: RetryPipelineBody = parse_body(body, Error::BadRequest)?;
        let runner = self.runner_in(query, true)?;
        self.refuse_beside_pr(&runner, &request.pipeline)?;
        let pipeline = runner.skip_plan_judge(&request.pipeline, &self.current_settings())?;

        Ok(to_json(&pipeline))
    }

    /// Refuses that pipeline `id` of `runner` goes on once its issue has a pull request.
    fn refuse_beside_pr(&self, runner: &crate::run::Runner, id: &str) -> Result<()> {
        let Some(existing) = runner
            .pipeline(id)
            .filter(|existing| existing.kind == WorkKind::Issue)
        else {
            return Ok(());
        };

        self.refuse_if_issue_has_pr(
            &runner.repo().root().to_string_lossy(),
            existing.number,
            "retrying implementation",
        )
    }

    fn discard_lane_gate(&self, body: &[u8]) -> Result<Vec<u8>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct DiscardGateRequest {
            pipeline: String,
            #[serde(default)]
            repo: Option<String>,
        }

        let request: DiscardGateRequest = parse_body(body, Error::BadRequest)?;
        let Some(repo_path) = request.repo.as_deref() else {
            self.runner()?.discard_pipeline(&request.pipeline)?;

            return Ok(to_json(&self.hub_view()));
        };
        // The repository's root first (subdirectories and symlinks resolved): a project of
        // the window's at it has the runner whose discard this is. Only the open project's
        // or a followed repository's, as every route that names a repository.
        let repo = self.watched_repo(repo_path)?;
        let root = repo.root();
        if let Some(runner) = self.live_runner_at(root) {
            runner.discard_pipeline_gate(&request.pipeline)?;
        } else {
            // Not under `open_lock`: the file's lock can be another window's for a while,
            // and every project opened here would wait behind it.
            crate::run::pipeline::discard_persisted_gate(
                &repo.pipelines_file(),
                &request.pipeline,
            )?;
            // A runner made for the repository meanwhile (Autopilot's, a switch to it) may
            // have read the gate as waiting, and would go on counting it: it discards it
            // too. The file's discard is done, so what the runner makes of it is not this
            // request's failure.
            if let Some(runner) = self.live_runner_at(root) {
                drop(runner.discard_pipeline(&request.pipeline));
            }
        }

        Ok(to_json(&self.hub_view()))
    }

    fn delete_work_item(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: DeleteWorkBody = parse_body(body, Error::BadRequest)?;
        let runner = self.runner()?;
        runner.tell_only_here(&request.id, request.seen.as_deref())?;
        let report = runner.delete_work_item(&request.id)?;

        Ok(to_json(&report))
    }

    fn clear_done_work(&self) -> Result<Vec<u8>> {
        let report = self.runner()?.clear_done_work()?;
        Ok(to_json(&report))
    }

    /// The reply to `POST /api/lane/retry`: starts the failed or stopped pipeline in the body
    /// again from the stage it ended at, and answers the pipeline.
    fn retry_lane(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let request: RetryPipelineBody = parse_body(body, Error::BadRequest)?;
        let runner = self.runner_in(query, true)?;
        self.refuse_beside_pr(&runner, &request.pipeline)?;
        let pipeline = runner.retry_pipeline(&request.pipeline, &self.current_settings())?;

        Ok(to_json(&pipeline))
    }
}

/// Summary of an existing open or merged PR blocking new planning/implementation on an issue.
pub(super) struct IssuePrBlock {
    pub(super) label: String,
    pub(super) merged: bool,
}

impl IssuePrBlock {
    pub(super) const fn verb(&self) -> &'static str {
        if self.merged { "merged" } else { "open" }
    }
}

/// The start of `diff`, up to a whole file within [`MAX_PULL_DIFF_BYTES`], and how many files are
/// left out.
fn whole_files(diff: &str) -> (&str, usize) {
    let parts = crate::lane::sections(diff);
    let mut shown = 0;
    let whole = parts
        .iter()
        .take_while(|part| {
            shown += part.len();

            shown <= MAX_PULL_DIFF_BYTES
        })
        .count();
    let end = parts[..whole].iter().map(|part| part.len()).sum::<usize>();
    let start = diff.len() - parts.iter().map(|part| part.len()).sum::<usize>();

    (&diff[start..start + end], parts.len() - whole)
}
