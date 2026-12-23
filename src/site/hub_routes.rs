//! The part of [`Site`] that answers the routes of the Hub, Autopilot's view and pause, the
//! lanes' pipelines and a pull request's review: `/api/hub`, `/api/autopilot`, `/api/lane`,
//! `/api/lanes`, `/api/pipelines` and `/api/pr`, with the bodies they read.

use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use serde::{Deserialize, Serialize};
use wry::http::Method;

use super::Site;
use super::http::{
    Reply, json_or_error, not_allowed, not_found, on, parse_body, query_value, to_json,
};
use crate::error::{Error, Result};
use crate::lane::{self, Lane, WorkKind};
use crate::repo::Repo;
use crate::run::pipeline::{
    ApproveGateRequest, ReviseGateRequest, StartPipelineRequest, SubmitPrReviewRequest,
};
use crate::settings::Settings;
use crate::sync::lock;

/// The body of `POST /api/lane/retry`.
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
    /// The engineer was told what is only in the thread's worktree, and deletes it all the same
    /// ([`Runner::tell_only_here`]).
    #[serde(default)]
    lose: bool,
}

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
    /// The replies to this file's routes, and 404 for any other path: [`Site::respond`] sends
    /// here every path that is none of its own.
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
            view.catch_up_held = self.catch_up_held_for_disk();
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
            "/api/hub/sync" => on(method, &Method::POST, "POST with no body", || {
                self.hub.sync_all(triages_with_memory(
                    &self.current_settings(),
                    self.memory.is_ready(),
                ));
                Ok(to_json(&self.hub_view()))
            }),
            "/api/hub/evaluate" => on(
                method,
                &Method::POST,
                "POST {\"repo\": ..., \"kind\": ..., \"number\": ...}",
                || self.hub_evaluate(body),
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

                let use_memory =
                    triages_with_memory(&self.current_settings(), self.memory.is_ready());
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

    fn hub_evaluate(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: HubEvaluateRequest = parse_body(body, Error::BadRequest)?;
        let (mut item, forced_agent) = if request.force {
            // Fail fast before mutating cache or recalling memory when closing or unconfigured.
            let settings = self.current_settings();
            let agent = self.require_forced_eval_agent(&settings)?;
            let use_memory = settings.team_memory().resolve(self.memory.is_ready());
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

    fn hub_close_issue(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: HubCloseIssueRequest = parse_body(body, Error::BadRequest)?;
        let repo = self
            .hub
            .cached_repo(&request.repo)
            .or_else(|| Repo::open(Path::new(&request.repo)).ok().map(Arc::new));
        let active_pipe = repo.as_deref().and_then(|repo| {
            self.live_runner_at(repo.root())
                .and_then(|runner| {
                    runner.with_pipelines(|list| {
                        list.iter()
                            .find(|p| {
                                p.kind == WorkKind::Issue
                                    && p.number == request.number
                                    && p.status.is_active()
                            })
                            .map(|p| p.id.clone())
                    })
                })
                .or_else(|| {
                    crate::run::pipeline::read_pipelines_summary(&repo.pipelines_file())
                        .into_iter()
                        .find(|p| {
                            p.kind == WorkKind::Issue
                                && p.number == request.number
                                && p.status.is_active()
                        })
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

        let still_open = self.hub.open_issue_numbers(repo_root);
        if self.plans.retire_for_closed_issues(
            &request.repo,
            &[request.number],
            still_open.as_ref(),
        ) > 0
        {
            (self.signals.hub)();
        }

        Ok(to_json(&HubCloseIssueReply {
            closed: true,
            comment_url: outcome.comment_url,
            comment_error: outcome.comment_error,
            hub: self.hub_view(),
        }))
    }

    /// Replies to `/api/lanes/preview`, `/api/pipelines`, `/api/lane/*`, and
    /// `/api/pr/submit-review`.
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
                Ok(self
                    .runner_in(query, true)?
                    .with_pipelines(|list| to_json(&list)))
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
            "/api/lane/retry" => on(method, &Method::POST, "POST {\"pipeline\": \"R1\"}", || {
                self.retry_lane(query, body)
            }),
            "/api/work/delete" => on(method, &Method::POST, "POST {\"id\": \"R1\"}", || {
                self.delete_work_item(body)
            }),
            "/api/work/clear-done" => on(method, &Method::POST, "POST with no body", || {
                self.clear_done_work()
            }),
            "/api/pr/submit-review" => on(
                method,
                &Method::POST,
                "POST {\"number\": ..., \"verdict\": ..., ...}",
                || self.submit_pr_review(body),
            ),
            "/api/pr/ready" => on(
                method,
                &Method::POST,
                "POST {\"target\": \"<pr-url-or-number>\", \"repo\"?: \"...\"}",
                || self.pr_mark_ready(body),
            ),
            "/api/pr/diff" => on(method, &Method::GET, "GET ?number=<n>", || {
                self.pr_diff_detail(query)
            }),
            "/api/pr/checks" => on(method, &Method::GET, "GET ?target=<url-or-number>", || {
                self.pr_checks(query)
            }),
            "/api/pr/check-log" => on(method, &Method::GET, "GET ?run_id=<id>", || {
                self.pr_check_log(query)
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
        let use_memory = settings.team_memory().resolve(self.memory.is_ready());

        // The runner's own repository, so the item is looked up where it starts.
        let runner = self.runner_in(query, true)?;
        let repo_root = runner.repo().root().to_string_lossy().into_owned();
        if request.kind == WorkKind::Issue
            && let Some(pr) = self.open_pr_for_issue(&repo_root, request.number)
        {
            return Err(Error::BadRequest(format!(
                "issue #{} already has {} {}; review or update that PR instead of starting \
                 a new implementation",
                request.number,
                pr.label,
                pr.verb()
            )));
        }

        self.fill_start_request(&mut request, &repo_root, use_memory);
        if !use_memory {
            request.memories.clear();
        }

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
        let use_memory = settings.team_memory().resolve(self.memory.is_ready());
        let runner = self.runner_in(query, true)?;
        let repo_root = runner.repo().root().to_string_lossy().into_owned();
        self.fill_start_request(&mut request, &repo_root, use_memory);
        if !use_memory {
            request.memories.clear();
        }

        let started = runner.resolve_conflicts(request, &settings)?;

        Ok(to_json(&started))
    }

    /// Fills in from the Hub's cached item what a start request left out (the page sends only
    /// what it shows), and for a CI fix, what the Hub read of the failure (`ci_context`).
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

    /// The runner of the window's project at `root`, open or in the background pool. Acquires
    /// `project.read()` then `background_projects` (matching `Site::live_runners`) without
    /// taking `open_lock`, so fast-pool plan routes never stall behind slow project switches.
    pub(super) fn live_runner_at(&self, root: &Path) -> Option<Arc<crate::run::Runner>> {
        let project = self.project.read().unwrap_or_else(PoisonError::into_inner);
        let bg = lock(&self.background_projects);
        if let Some(p) = project.as_ref().filter(|p| p.repo.root() == root) {
            return Some(Arc::clone(&p.runner));
        }

        if let Some(p) = bg.get(root) {
            return Some(Arc::clone(&p.runner));
        }

        // Fallback for symlinked repository paths.
        let canonical = root.canonicalize().ok()?;
        if let Some(p) = project
            .as_ref()
            .filter(|p| p.repo.root().canonicalize().ok().as_ref() == Some(&canonical))
        {
            return Some(Arc::clone(&p.runner));
        }

        bg.iter().find_map(|(k, p)| {
            k.canonicalize()
                .ok()
                .filter(|c| c == &canonical)
                .map(|_| Arc::clone(&p.runner))
        })
    }

    fn submit_pr_review(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: SubmitPrReviewRequest = parse_body(body, Error::BadRequest)?;
        let outcome = self.runner()?.submit_pr_review(&request)?;
        Ok(to_json(&outcome))
    }

    fn delete_work_item(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: DeleteWorkBody = parse_body(body, Error::BadRequest)?;
        let runner = self.runner()?;
        if !request.lose {
            runner.tell_only_here(&request.id)?;
        }
        let report = runner.delete_work_item(&request.id)?;

        Ok(to_json(&report))
    }

    fn clear_done_work(&self) -> Result<Vec<u8>> {
        let report = self.runner()?.clear_done_work()?;
        Ok(to_json(&report))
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
        let reviewed = super::http::query_param(query, "pipeline")?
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
        let target = query_value(query, "target")
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| Error::BadRequest("expected ?target=<pr-url-or-number>".to_owned()))?;

        let repo = self.repo()?;
        let (gh, search_path) = self.gh()?;
        let checks = crate::github::pr_checks(&gh, repo.root(), &search_path, &target)?;

        Ok(to_json(&checks))
    }

    fn pr_check_log(&self, query: &str) -> Result<Vec<u8>> {
        let run_id = query_value(query, "run_id")
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| Error::BadRequest("expected ?run_id=<actions-run-id>".to_owned()))?;

        let repo = self.repo()?;
        let (gh, search_path) = self.gh()?;
        let log = crate::github::run_failed_log(&gh, repo.root(), &search_path, &run_id)?;

        Ok(to_json(&serde_json::json!({ "log": log })))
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
        let _held =
            crate::files::lock(&path.with_extension("lock")).map_err(|error| match error {
                std::fs::TryLockError::WouldBlock => Error::RecordLocked {
                    record: crate::error::Record::PrDrafts,
                    path: path.clone(),
                    seconds: crate::files::LOCK_WAIT.as_secs(),
                },
                std::fs::TryLockError::Error(source) => Error::WritePrDrafts {
                    path: path.clone(),
                    source,
                },
            })?;

        // Not written over: what a newer Postil saved, this one could not read back.
        if crate::files::is_newer_version(&path, PR_DRAFTS_VERSION) {
            return Err(Error::NewerPrDrafts {
                number: request.number,
            });
        }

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
        let _held =
            crate::files::lock(&path.with_extension("lock")).map_err(|error| match error {
                std::fs::TryLockError::WouldBlock => Error::RecordLocked {
                    record: crate::error::Record::PrDrafts,
                    path: path.clone(),
                    seconds: crate::files::LOCK_WAIT.as_secs(),
                },
                std::fs::TryLockError::Error(source) => Error::WritePrDrafts {
                    path: path.clone(),
                    source,
                },
            })?;

        if crate::files::is_newer_version(&path, PR_DRAFTS_VERSION) {
            return Err(Error::NewerPrDrafts { number });
        }

        match std::fs::remove_file(&path) {
            Ok(()) => Ok(b"[]".to_vec()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(b"[]".to_vec()),
            Err(source) => Err(Error::WritePrDrafts { path, source }),
        }
    }

    /// The reply to `POST /api/lane/retry`: starts the failed or stopped pipeline in the body
    /// again from the stage it ended at, and answers the pipeline.
    fn retry_lane(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let request: RetryPipelineBody = parse_body(body, Error::BadRequest)?;
        let runner = self.runner_in(query, true)?;
        if let Some(existing) = runner.pipeline(&request.pipeline)
            && existing.kind == WorkKind::Issue
            && let Some(pr) =
                self.open_pr_for_issue(&runner.repo().root().to_string_lossy(), existing.number)
        {
            return Err(Error::BadRequest(format!(
                "issue #{} already has {} {}; review or update that PR instead of retrying \
                 implementation",
                existing.number,
                pr.label,
                pr.verb()
            )));
        }

        let pipeline = runner.retry_pipeline(&request.pipeline)?;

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

/// Where the draft comments on pull request `number` are saved.
fn pr_drafts_file(repo: &Repo, number: u64) -> PathBuf {
    repo.postil_dir()
        .join("pr-reviews")
        .join(format!("PR{number}.json"))
}

/// Whether the Hub's triage reads team memory: when the settings triage on their own and team
/// memory is on (or auto while `hippius-mem` is ready).
pub(super) fn triages_with_memory(settings: &Settings, memory_ready: bool) -> bool {
    settings.lanes().auto_triage && settings.team_memory().resolve(memory_ready)
}

fn parse_pr_number_query(query: &str) -> Result<u64> {
    let raw = query_value(query, "number")
        .ok_or_else(|| Error::BadRequest("expected ?number=<pull-request-number>".to_owned()))?;
    raw.trim()
        .parse::<u64>()
        .ok()
        .filter(|&n| n >= 1)
        .ok_or_else(|| Error::BadRequest(format!("invalid PR number {raw:?}")))
}
