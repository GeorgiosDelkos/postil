//! HTTP route handlers for `/api/run*`, `/api/runs`, `/api/thread*`, `/api/layout`, and
//! `/api/kept`.

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use wry::http::{Method, StatusCode};

use super::Site;
use super::http::{
    Reply, given, json_or_error, not_allowed, not_found, on, parse_body, query_param, query_value,
    reply, to_json,
};
use super::views::{
    AddressPrCommentsBody, AnswerPermission, AnswerQuestion, ApplyThreadBody, AskRun, CancelRun,
    FixThreadCiBody, FollowRun, LayoutLimits, LayoutView, MergeThreadPrBody, OpenThreadPrBody,
    PreviewView, ReviewRun, SendRun, ThreadBody, UncommittedView,
};
use crate::agents;
use crate::effort::EffortJob;
use crate::error::{Error, Result, error_chain};
use crate::kept;
use crate::layout::{self, Layout, RawLayout};
use crate::repo::Repo;
use crate::review::Stage;
use crate::run::{Ending, OpenOnly, Runner};

/// What a thread's routes take as its `?id=`.
const FIRST_RUN: &str = "<the thread's first run>";

impl Site {
    /// The replies to `/api/thread` and the routes under it, as [`Site::respond`] gives them:
    /// a thread's record, and ending it. The record, the merge and the routes whose body is the
    /// thread alone ([`Site::on_thread`]) take `?repo=`, for a repository the Hub follows that
    /// is not open (issues #311, #345); the rest are the open project's, and
    /// [`Site::respond`] refuses them another repository.
    pub(super) fn respond_thread(
        &self,
        path: &str,
        method: &Method,
        query: &str,
        body: &[u8],
    ) -> Reply {
        match path {
            "/api/thread" => on(
                method,
                &Method::GET,
                "GET ?id=R1, with ?repo=<path> for another repository",
                || {
                    let id = given(query, "id", FIRST_RUN)?;

                    Ok(to_json(&self.thread_record(query, &id)?))
                },
            ),
            "/api/thread/only-here" => on(method, &Method::GET, "GET ?id=R1", || {
                let id = given(query, "id", FIRST_RUN)?;

                Ok(to_json(&self.runner()?.only_here(&id)?))
            }),
            "/api/thread/apply" => on(method, &Method::POST, "POST", || self.apply_thread(body)),
            "/api/thread/discard" => on(method, &Method::POST, "POST", || {
                self.discard_thread(query, body)
            }),
            "/api/thread/pr" => on(method, &Method::POST, "POST", || {
                self.open_pull_request(query, body)
            }),
            "/api/thread/pr/preview" => on(
                method,
                &Method::GET,
                "GET ?id=R1, with ?repo=<path> for another repository",
                || {
                    let id = given(query, "id", FIRST_RUN)?;

                    Ok(to_json(
                        &self.runner_in(query, true)?.preview_pull_request(&id)?,
                    ))
                },
            ),
            "/api/thread/pr/state" => on(method, &Method::POST, "POST", || {
                self.on_thread(query, body, Runner::check_pull_request)
            }),
            "/api/thread/pr/push" => on(method, &Method::POST, "POST", || {
                self.on_thread(query, body, Runner::push_pull_request)
            }),
            "/api/thread/pr/ready" => on(method, &Method::POST, "POST", || {
                self.on_thread(query, body, Runner::ready_pull_request)
            }),
            "/api/thread/pr/merge" => on(method, &Method::POST, "POST", || {
                self.merge_pull_request(query, body)
            }),
            "/api/thread/fix-ci" => on(method, &Method::POST, "POST", || {
                self.fix_pull_request_ci(body)
            }),
            "/api/thread/resolve-conflicts" => on(method, &Method::POST, "POST", || {
                self.resolve_pull_request_conflicts(body)
            }),
            "/api/thread/take-back-merge" => on(method, &Method::POST, "POST", || {
                self.on_thread(query, body, |runner, thread| {
                    runner.take_back_conflict_merge(thread)
                })
            }),
            "/api/thread/address-comments" => on(method, &Method::POST, "POST", || {
                self.address_pr_comments(body)
            }),
            _ => not_found(),
        }
    }

    /// The replies to `/api/run` and the routes under it, as [`Site::respond`] gives them.
    pub(super) fn respond_run(
        &self,
        path: &str,
        method: &Method,
        query: &str,
        body: &[u8],
    ) -> Reply {
        match path {
            "/api/run" => match *method {
                Method::GET => json_or_error(self.run_view(query)),
                Method::POST => json_or_error(self.send_run(body)),
                _ => not_allowed(
                    "GET the latest run (?after=<entries seen>) or one run (?id=R1), or POST a \
                     new one",
                ),
            },
            "/api/run/preview" => on(method, &Method::GET, "GET ?notes=N1,N2", || {
                self.preview_run(query)
            }),
            "/api/run/changes" => on(method, &Method::GET, "GET", || self.changes(query)),
            "/api/run/contexts" => on(method, &Method::GET, "GET", || {
                Ok(to_json(&self.runner()?.contexts()))
            }),
            "/api/run/cancel" => on(method, &Method::POST, "POST", || {
                self.cancel_run(query, body)
            }),
            "/api/run/permission" => on(method, &Method::POST, "POST", || {
                self.answer_permission(query, body)
            }),
            "/api/run/question" => on(method, &Method::POST, "POST", || {
                self.answer_question(query, body)
            }),
            "/api/run/review" => on(method, &Method::POST, "POST", || self.review_run(body)),
            "/api/run/follow" => on(method, &Method::POST, "POST", || self.follow_up(body)),
            "/api/run/ask" => on(method, &Method::POST, "POST {\"note\": {...}}", || {
                self.ask(body)
            }),
            "/api/run/uncommitted" => on(
                method,
                &Method::GET,
                "GET, with ?file=<path> for a file",
                || self.uncommitted(query),
            ),
            _ => not_found(),
        }
    }

    /// The replies to `/api/layout` and `/api/kept`, which every window of this Mac shares.
    pub(super) fn respond_kept(&self, path: &str, method: &Method, body: &[u8]) -> Reply {
        let json = |body| reply(StatusCode::OK, "application/json", body);

        match (path, method) {
            ("/api/layout", &Method::GET) => json(self.layout()),
            ("/api/layout", &Method::PUT) => json_or_error(self.save_layout(body)),
            ("/api/layout", _) => not_allowed("GET the pane widths or PUT new ones"),
            (_, &Method::GET) => json_or_error(self.kept()),
            (_, &Method::POST) => json_or_error(self.keep(body)),
            _ => not_allowed("GET what is kept or POST a change of it"),
        }
    }

    /// The reply to `GET /api/layout`: the pane widths and their limits.
    pub(super) fn layout(&self) -> Vec<u8> {
        let layout = self
            .layout_file
            .as_deref()
            .map_or_else(Layout::default, layout::load);
        to_json(&LayoutView {
            layout,
            defaults: Layout::default(),
            limits: LayoutLimits {
                sidebar: [*layout::SIDEBAR.start(), *layout::SIDEBAR.end()],
                tray: [*layout::TRAY.start(), *layout::TRAY.end()],
                map: [*layout::MAP.start(), *layout::MAP.end()],
            },
        })
    }

    /// The reply to `PUT /api/layout`: saves the widths in the body and answers `{}`; the
    /// page already holds what it sent.
    pub(super) fn save_layout(&self, body: &[u8]) -> Result<Vec<u8>> {
        let layout: RawLayout = serde_json::from_slice(body)
            .map_err(|error| Error::BadRequest(format!("unreadable layout: {error}")))?;
        let file = self.layout_file.as_deref().ok_or(Error::NoHome)?;

        // Checked here, not by serde: a serde error would carry a line and column and the
        // "unreadable layout" prefix, and the page shows this message as it is.
        let layout = Layout::try_from(layout).map_err(Error::BadRequest)?;
        layout::save(file, &layout)?;

        Ok(b"{}".to_vec())
    }

    /// The reply to `GET /api/kept`: what the engineer wrote and did not send, by store.
    pub(super) fn kept(&self) -> Result<Vec<u8>> {
        let file = self.kept_file.as_deref().ok_or(Error::NoHome)?;

        kept::all(file).map(|stores| to_json(&stores))
    }

    /// The reply to `POST /api/kept`: makes the change in the body, unless another window made
    /// one first (`kept::change`).
    pub(super) fn keep(&self, body: &[u8]) -> Result<Vec<u8>> {
        let change = serde_json::from_slice(body)
            .map_err(|error| Error::BadRequest(format!("unreadable change: {error}")))?;
        let file = self.kept_file.as_deref().ok_or(Error::NoHome)?;

        kept::change(file, change).map(|outcome| to_json(&outcome))
    }

    /// The open project's repository and its runner, read together: two separate reads could
    /// straddle a switch of project and pair one project's repository with another's runner.
    pub(super) fn repo_and_runner(&self) -> Result<(Arc<Repo>, Arc<Runner>)> {
        self.open_project(|project| (Arc::clone(&project.repo), Arc::clone(&project.runner)))
    }

    /// Where `gh` is, and the search path it runs with; waits for the agent scan.
    pub(super) fn gh(&self) -> Result<(PathBuf, OsString)> {
        let search_path = self.agents.wait();
        let gh = agents::find_program("gh", &search_path).ok_or(Error::NoGh)?;
        Ok((gh, search_path))
    }

    /// The open project's runner.
    pub(super) fn runner(&self) -> Result<Arc<Runner>> {
        self.open_project(|project| Arc::clone(&project.runner))
    }

    /// The reply to `GET /api/runs`: every run's id, the live ones with their threads, and a
    /// lightweight summary `index` for building the sidebar's Work Tree without fetching full logs.
    /// With `?repo=<path>`, of that repository's live runner, open or in the background, as
    /// `GET /api/run` reads one: only a repository [`Site::watched_repo`] accepts, and never
    /// the open project's runs in its place (issue #376).
    pub(super) fn runs(&self, query: &str) -> Result<Vec<u8>> {
        let runner = match query_param(query, "repo")? {
            Some(path) => self.live_watched_runner(&path, "its runs")?,
            None => self.runner()?,
        };
        let index = runner.index()?;
        let ids: Vec<&str> = index.iter().map(|entry| entry.id.as_str()).collect();
        let live: Vec<_> = runner
            .live()
            .into_iter()
            .map(|(id, thread)| serde_json::json!({ "id": id, "thread": thread }))
            .collect();

        Ok(to_json(&serde_json::json!({
            "runs": ids,
            "live": live,
            "index": index,
        })))
    }

    /// The reply to `GET /api/run`: with `?id=R2`, that run, else the latest run, or `null`
    /// when the project has none; either with its entries from number `?after=` on, without
    /// its notes and prompt unless that is 0. With `?repo=<path>`, of that repository's runner,
    /// open or in the background ([`Site::watched_runner`]): the Hub reads a waiting run of
    /// another repository there to answer it in place (issue #302).
    fn run_view(&self, query: &str) -> Result<Vec<u8>> {
        let runner = self.runner_in(query, false)?;
        let after = after_of(query)?;
        match query_value(query, "id") {
            Some(id) => Ok(to_json(&runner.view_of(&id, after)?)),
            None => Ok(to_json(&runner.view(after)?)),
        }
    }

    /// The reply to `POST /api/run/cancel`: stops the run in the body, and answers `{}`. With
    /// `?repo=<path>`, in that repository's live runner, open or in the background, so the Hub
    /// stops another repository's run in place (issue #340). Only a repository
    /// [`Site::watched_repo`] accepts is reached, and a Stop never makes a runner: with none
    /// live there, nothing of it is under way.
    fn cancel_run(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let request: CancelRun = parse_body(body, Error::BadRequest)?;
        let runner = match query_param(query, "repo")? {
            Some(path) => {
                let repo = self.watched_repo(&path)?;
                self.live_runner_at(repo.root()).ok_or_else(|| {
                    Error::BadRequest(format!("{} is not under way in this window", request.run))
                })?
            }
            None => self.runner()?,
        };
        runner.cancel(&request.run)?;

        Ok(b"{}".to_vec())
    }

    /// The reply to `GET /api/run/changes?from=R1&to=R3`: what runs `from` to `to` changed
    /// (`Runner::changes`). `to` is `from` when left out.
    fn changes(&self, query: &str) -> Result<Vec<u8>> {
        let from = given(query, "from", "<run id>")?;
        let to = query_param(query, "to")?.unwrap_or_else(|| from.clone());
        Ok(to_json(&self.runner()?.changes(&from, &to)?))
    }

    /// The reply to `POST /api/run`: sends the notes in the body to the agent, and answers
    /// `{}`. The page fetches the run (`GET /api/run`), as after every change.
    fn send_run(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: SendRun = parse_body(body, Error::BadRequest)?;
        let settings = self.current_settings();
        let agent = match &request.agent {
            Some(name) => settings.chosen_agent(name)?,
            None => settings.default_agent()?,
        };
        let agent = settings.for_job(agent, EffortJob::Build);
        self.runner()?
            .send(agent, &request.notes, settings.team_memory())?;

        Ok(b"{}".to_vec())
    }

    /// The reply to `POST /api/run/ask` `{"note": {...}}`: asks the question in the body, a new
    /// note as `POST /api/notes` takes one, of the settings' agent, and returns every note, the
    /// ask last (`Runner::ask`). The page fetches the run, as after a send.
    fn ask(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: AskRun = parse_body(body, Error::InvalidNote)?;
        let settings = self.current_settings();
        let agent = settings.for_job(settings.default_agent()?, EffortJob::Build);
        let review = self
            .runner()?
            .ask(agent, request.note, settings.team_memory())?;

        Ok(to_json(&review))
    }

    /// The reply to `GET /api/run/uncommitted`, with `?file=<path>` for an ask on a file: the
    /// engineer's changes since the last commit, which a new thread does not see, and whether
    /// the file is among them, as the send step's preview says for its notes.
    fn uncommitted(&self, query: &str) -> Result<Vec<u8>> {
        let files: Vec<String> = query_param(query, "file")?.into_iter().collect();
        // Answers no-project as the other run routes do, before reading the working tree.
        let repo = self.repo()?;
        Ok(to_json(&uncommitted_among(&repo, &files)))
    }

    /// The reply to `GET /api/run/preview?notes=N1,N2[&agent=Claude]`.
    fn preview_run(&self, query: &str) -> Result<Vec<u8>> {
        let ids = given(query, "notes", "N1,N2")?;
        let ids: Vec<String> = ids.split(',').map(str::to_owned).collect();
        let requested_agent = query_param(query, "agent")?;
        let settings = self.current_settings();
        let memory = settings.team_memory();
        let agent = requested_agent
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .and_then(|name| settings.chosen_agent(name).ok())
            .or_else(|| settings.default_agent().ok())
            .map(|choice| choice.name);

        // One project's runner and repository: the prompt's files are looked up in the tree
        // they were read from, even if the project is switched meanwhile.
        let (repo, runner) = self.repo_and_runner()?;
        let prompt = runner.preview(&ids, memory, agent.as_deref())?;
        let uncommitted = uncommitted_among(&repo, &prompt.files);

        Ok(to_json(&PreviewView {
            prompt: prompt.text,
            files: prompt.files,
            uncommitted,
        }))
    }

    /// The reply to `POST /api/run/permission`, to the open project's runner or, with
    /// `?repo=<path>`, to the runner that holds that repository's run, in the background too
    /// (issue #302). The runner checks the option against what the agent offered, as for the
    /// open project: what Postil answers itself, or refuses, never reaches the page.
    fn answer_permission(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let answer: AnswerPermission = parse_body(body, Error::BadRequest)?;
        self.runner_in(query, false)?
            .answer(&answer.run, answer.request, &answer.option)?;
        Ok(b"{}".to_vec())
    }

    /// The reply to `POST /api/run/review`: starts the reviewers the body picks on the run, or
    /// the settings' when it picks none, in order, and answers `{}`.
    fn review_run(&self, body: &[u8]) -> Result<Vec<u8>> {
        let review: ReviewRun = parse_body(body, Error::BadRequest)?;

        // Loaded once, so every reviewer is checked against the same revision of the file.
        let settings = self.current_settings();
        let reviewers = match &review.reviewers {
            Some(slots) if slots.is_empty() => {
                return Err(Error::BadRequest("pick at least one reviewer".to_owned()));
            }
            Some(slots) => settings.slot_choices(slots)?,
            None => settings.reviewer_choices()?,
        };
        let count = reviewers.len();
        let reviewers = reviewers
            .into_iter()
            .zip(1..)
            .map(|(choice, reviewer)| {
                let stage = Stage {
                    of: review.of.clone(),
                    reviewer,
                    reviewers: count,
                };
                let job = if stage.judges() {
                    EffortJob::Judge
                } else {
                    EffortJob::Review
                };
                settings.for_job(choice, job)
            })
            .collect();
        self.runner()?
            .review(&review.of, reviewers, settings.team_memory())?;

        Ok(b"{}".to_vec())
    }

    /// The reply to `POST /api/run/follow`: sends the engineer's follow-up to the agent that
    /// ran the run it follows, and answers `{}`. The settings' choice for that agent is used
    /// only when a fresh agent starts; a kept one goes on with its own (`Runner::follow_up`).
    fn follow_up(&self, body: &[u8]) -> Result<Vec<u8>> {
        let follow: FollowRun = parse_body(body, Error::BadRequest)?;
        let runner = self.runner()?;
        let settings = self.current_settings();
        let turn = runner.turn_to_follow(&follow.of)?;
        let agent = settings.chosen_agent(&runner.agent_of(&turn)?)?;
        let agent = settings.for_job(agent, EffortJob::Build);
        runner.follow_up(&follow.of, agent, &follow.text, settings.team_memory())?;

        Ok(b"{}".to_vec())
    }

    /// Thread `id`'s record for `GET /api/thread`: the open project's, or with `?repo=` that
    /// repository's, from its runner when one is live, else read from its threads file. A read
    /// never makes a runner, and reaches only a repository [`Site::watched_repo`] accepts.
    fn thread_record(&self, query: &str, id: &str) -> Result<Option<crate::run::ThreadView>> {
        let Some(path) = query_param(query, "repo")? else {
            return self.runner()?.thread_view(id);
        };
        let repo = self.watched_repo(&path)?;
        match self.live_runner_at(repo.root()) {
            Some(runner) => runner.thread_view(id),
            None => Runner::thread_view_unheld(&repo, id),
        }
    }

    /// The reply to `POST /api/thread/apply`: applies the thread in the body to the working
    /// tree, three-way if the body asks, and answers `{}`.
    fn apply_thread(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: ApplyThreadBody = parse_body(body, Error::BadRequest)?;
        let ending = if request.three_way {
            Ending::ApplyThreeWay
        } else {
            Ending::Apply
        };
        let runner = self.runner()?;
        runner.tell_only_here(&request.thread, request.seen.as_deref())?;

        Ok(to_json(&runner.end_thread(&request.thread, ending)?))
    }

    /// The reply to `POST /api/thread/discard`: discards the thread in the body, of the
    /// repository [`Site::on_thread`] would reach, and answers `{}`.
    fn discard_thread(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let request: ThreadBody = parse_body(body, Error::BadRequest)?;
        let runner = self.runner_of_thread(query, &request)?;
        runner.tell_only_here(&request.thread, request.seen.as_deref())?;
        runner.end_thread(&request.thread, Ending::Discard)?;

        Ok(b"{}".to_vec())
    }

    /// The reply to the `POST` routes under `/api/thread` whose body is the thread alone
    /// (`discard`, `pr/state`, `pr/push`, `pr/ready`, `take-back-merge`): does `act` on
    /// that thread with the open project's runner, or with `?repo=<path>` that repository's,
    /// and answers `{}`. A pull request's work is only started, and goes on after the reply:
    /// `GET /api/thread` shows it.
    ///
    /// With `?repo=`, only a repository [`Site::watched_repo`] accepts is reached, and only its
    /// live runner, open or in the background, as a Stop reaches it: none is made, so a discard
    /// never starts a runner as a side effect, and a repository with none live holds no thread
    /// this window could end (issue #345).
    fn on_thread(
        &self,
        query: &str,
        body: &[u8],
        act: fn(&Arc<Runner>, &str) -> Result<()>,
    ) -> Result<Vec<u8>> {
        let request: ThreadBody = parse_body(body, Error::BadRequest)?;
        act(&self.runner_of_thread(query, &request)?, &request.thread)?;

        Ok(b"{}".to_vec())
    }

    /// The runner that has the thread of `request`, as [`Site::on_thread`] says.
    fn runner_of_thread(&self, query: &str, request: &ThreadBody) -> Result<Arc<Runner>> {
        match query_param(query, "repo")? {
            Some(path) => {
                self.live_watched_runner(&path, &format!("its thread {}", request.thread))
            }
            None => self.runner(),
        }
    }

    /// The live runner, open or in the background, of the repository at `path`, which
    /// [`Site::watched_repo`] accepts. None is made: a read or an act there never starts a
    /// runner as a side effect (issue #345).
    ///
    /// # Errors
    ///
    /// As [`Site::watched_repo`], and [`Error::BadRequest`] with none live, saying that `what`
    /// of it is reached once it is opened or switched to (issue #364).
    fn live_watched_runner(&self, path: &str, what: &str) -> Result<Arc<Runner>> {
        let repo = self.watched_repo(path)?;
        self.live_runner_at(repo.root()).ok_or_else(|| {
            Error::BadRequest(format!(
                "{} is not open in this window and runs nothing in the background: open it, \
                 or switch to it, to reach {what}",
                repo.root().display()
            ))
        })
    }

    /// The reply to `POST /api/thread/pr`: opens a draft pull request from the thread in the body,
    /// in the runner [`Site::merge_pull_request`] would use: a repository whose work was done
    /// before this window opened has none live. With `read`, only with the text and at the commit
    /// the page showed (`GET /api/thread/pr/preview`).
    fn open_pull_request(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let request: OpenThreadPrBody = parse_body(body, Error::BadRequest)?;
        self.runner_in(query, true)?.open_pull_request(
            &request.thread,
            request.read.as_ref().map(OpenOnly::Read),
            |_| {},
        )?;

        Ok(b"{}".to_vec())
    }

    /// The reply to `POST /api/thread/pr/merge`: merges the thread's pull request on GitHub, in
    /// the runner of the repository `?repo=` names, open or in the background, or the open
    /// project's without it (issue #311). Any other repository is refused before a runner is
    /// made; the runner's own refusals (commits not pushed, the pull request not open, work
    /// under way, its head moved since the last push) apply whichever repository it is.
    fn merge_pull_request(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let request: MergeThreadPrBody = parse_body(body, Error::BadRequest)?;
        self.runner_in(query, true)?.merge_pull_request(
            &request.thread,
            request.method,
            request.cleanup,
        )?;
        Ok(b"{}".to_vec())
    }

    fn fix_pull_request_ci(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: FixThreadCiBody = parse_body(body, Error::BadRequest)?;
        let settings = self.current_settings();
        self.runner()?
            .fix_pull_request_ci(&request.thread, &request.latest_run, &settings)?;

        Ok(b"{}".to_vec())
    }

    /// The reply to `POST /api/thread/resolve-conflicts`: has the thread's own agent resolve
    /// its pull request's conflicts with the base branch, in a follow-up, and answers `{}`.
    fn resolve_pull_request_conflicts(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: FixThreadCiBody = parse_body(body, Error::BadRequest)?;
        let settings = self.current_settings();
        self.runner()?.resolve_pull_request_conflicts(
            &request.thread,
            &request.latest_run,
            None,
            &settings,
        )?;

        Ok(b"{}".to_vec())
    }

    fn address_pr_comments(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: AddressPrCommentsBody = parse_body(body, Error::BadRequest)?;
        let settings = self.current_settings();
        self.runner()?
            .address_pr_comments(&request.latest_run, &request.comments, &settings)?;

        Ok(b"{}".to_vec())
    }

    /// The reply to `POST /api/run/question`, routed as [`Site::answer_permission`] is.
    fn answer_question(&self, query: &str, body: &[u8]) -> Result<Vec<u8>> {
        let answer: AnswerQuestion = parse_body(body, Error::BadRequest)?;
        self.runner_in(query, false)?
            .reply(&answer.run, answer.request, answer.content)?;
        Ok(b"{}".to_vec())
    }
}

/// The `after` of `GET /api/run?after=N`: the number of entries the page has; 0 without it.
fn after_of(query: &str) -> Result<usize> {
    query_param(query, "after")?.map_or(Ok(0), |after| {
        after.parse().map_err(|_| {
            Error::BadRequest(format!("after={after:?}: expected a number of entries"))
        })
    })
}

/// The engineer's changes since the last commit, and which of `files` are among them.
fn uncommitted_among(repo: &Repo, files: &[String]) -> UncommittedView {
    // One `git status` each time the send step reads the prompt or an ask opens, on the
    // request thread: as long as `git status` in a terminal ([`Repo::uncommitted`]). One
    // that fails costs the warning, not the prompt or the question.
    let (entries, uncommitted_error) = match repo.uncommitted() {
        Ok(entries) => (Some(entries), None),
        Err(error) => (None, Some(error_chain(&error))),
    };
    // A rename's source too: a noted file renamed away is in the agent's copy as it was.
    let uncommitted_paths: Vec<&String> = entries
        .iter()
        .flatten()
        .flat_map(|(path, source)| std::iter::once(path).chain(source))
        .collect();
    // A path ending in `/` is an untracked folder: every noted file in it is one the
    // agent's copy lacks.
    let is_uncommitted = |file: &String| {
        uncommitted_paths
            .iter()
            .any(|path| *path == file || (path.ends_with('/') && file.starts_with(*path)))
    };
    let uncommitted_noted = files
        .iter()
        .filter(|file| is_uncommitted(file))
        .cloned()
        .collect();

    UncommittedView {
        uncommitted: entries.as_ref().map(Vec::len),
        uncommitted_noted,
        uncommitted_error,
    }
}
