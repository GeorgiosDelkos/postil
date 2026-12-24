//! The routes of the map: `/api/analysis` and those under it.

use wry::http::{Method, Request};

use super::Site;
use super::http::{
    Reply, json_or_error, not_allowed, not_found, on, parse_body, query_param, query_value, to_json,
};
use super::views::CheckView;
use crate::analysis::{self, AnalysisJob, AnalyzeRequest, UpdateRequest, Verdict};
use crate::effort::EffortJob;
use crate::error::{Error, Result, error_chain};
use crate::run::StartedUpdate;

impl Site {
    /// The replies to `/api/analysis` and the routes under it. [`Site::respond`] sends every
    /// path that starts with `/api/analysis` here, so a path that is none of these (such as
    /// `/api/analysisx`) is not found here. Takes the whole request so that dispatch stays one
    /// line: `respond` is at clippy's length limit.
    pub(super) fn respond_analysis(&self, request: &Request<Vec<u8>>) -> Reply {
        let (method, body) = (request.method(), request.body());
        let query = request.uri().query().unwrap_or("");
        match request.uri().path() {
            "/api/analysis" => match *method {
                Method::GET => json_or_error(self.analysis(query)),
                Method::POST => json_or_error(self.start_analysis(body)),
                Method::DELETE => json_or_error(self.delete_diagram(query)),
                _ => not_allowed(
                    "GET, GET ?at=<commit>, POST {\"kind\": ...}, or DELETE ?diagram=<id>",
                ),
            },
            "/api/analysis/update" => on(
                method,
                &Method::POST,
                "POST {\"diagram\": ...}, or with no body for every diagram",
                || self.update_analysis(body),
            ),
            "/api/analysis/start-over" => on(method, &Method::POST, "POST with no body", || {
                self.start_analysis_over()
            }),
            "/api/analysis/check" => on(method, &Method::POST, "POST with no body", || {
                self.check_analysis()
            }),
            _ => not_found(),
        }
    }

    /// The reply to `GET /api/analysis`: the diagrams, each code reference placed where its
    /// code is now, with the files not on the map (`analysis::view`), or `null` when there is
    /// no analysis. With `?at=<commit>`, the diagrams alone, placed where the code is in that
    /// commit (`analysis::at`), for a run's change map. Reads the analysis file and never
    /// writes it.
    fn analysis(&self, query: &str) -> Result<Vec<u8>> {
        let repo = self.repo()?;
        if let Some(commit) = query_param(query, "at")? {
            return Ok(to_json(&analysis::at(&repo, &commit)?));
        }

        let analysis = analysis::current(&repo)?.map(|analysis| analysis::view(&repo, analysis));

        Ok(to_json(&analysis))
    }

    /// The reply to `POST /api/analysis` `{"kind": ..., "of": ..., "question": ...}`: starts an
    /// analysis run of the settings' Analyzer (`Runner::analyze`), and answers `{"run": "R5"}`.
    /// The page follows that run by its id: it is not the Run tab's latest.
    fn start_analysis(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: AnalyzeRequest = parse_body(body, Error::BadRequest)?;
        self.analyze(AnalysisJob::New(request))
    }

    /// The reply to `POST /api/analysis/update`, with `{"diagram": "D1"}` or no body for every
    /// diagram: starts an update of the outdated nodes and the files not on the map, as
    /// [`Site::start_analysis`] starts an analysis. An update of every diagram with nothing
    /// to send, while the checkout moved to another history, starts no run, moves `checked`,
    /// and answers `{"run": null}`.
    fn update_analysis(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: UpdateRequest = if body.is_empty() {
            UpdateRequest::default()
        } else {
            parse_body(body, Error::BadRequest)?
        };
        self.analyze(AnalysisJob::Update(request))
    }

    fn analyze(&self, job: AnalysisJob) -> Result<Vec<u8>> {
        let settings = self.current_settings();
        let agent = settings.for_job(settings.analyzer()?, EffortJob::Map);
        let run = self.runner()?.analyze(agent, job, settings.team_memory())?;

        Ok(to_json(&serde_json::json!({ "run": run })))
    }

    /// The reply to `POST /api/analysis/check`, which the page sends on each refresh: compares
    /// the analysis's `checked` with `HEAD` (`analysis::check_head`), and starts the forced
    /// update of the settings' Analyzer when the move needs one (`Runner::analyze_checked`).
    /// Answers what happened ([`CheckView`]); a start that is refused is an answer, not an
    /// error, since the page checks with the map closed too. The body is not read.
    fn check_analysis(&self) -> Result<Vec<u8>> {
        let (repo, runner) = self.repo_and_runner()?;
        let view = match analysis::check_head(&repo)? {
            Verdict::Same => CheckView::Same,
            Verdict::Untouched => CheckView::Untouched,
            Verdict::Diverged => CheckView::Diverged,
            Verdict::Update {
                expected,
                head,
                planned,
            } => {
                let settings = self.current_settings();
                match settings.analyzer() {
                    Err(error) => CheckView::Blocked {
                        reason: error_chain(&error),
                    },
                    Ok(agent) => {
                        let threshold = f64::from(
                            settings
                                .autopilot()
                                .quota_pause_threshold_percent
                                .clamp(10, 100),
                        );
                        if let crate::usage::quota::QuotaGate::OverLimit {
                            agent: limited,
                            used_percent,
                        } = self.quotas.check_gate(&[agent.name.as_str()], threshold)
                        {
                            CheckView::Blocked {
                                reason: format!(
                                    "{limited} quota at {used_percent:.0}% (limit {threshold:.0}%)"
                                ),
                            }
                        } else {
                            match runner.analyze_checked(
                                settings.for_job(agent, EffortJob::Map),
                                settings.team_memory(),
                                expected.as_ref(),
                                &head,
                                planned,
                            )? {
                                StartedUpdate::Started { run, commit } => {
                                    CheckView::Updated { run, commit }
                                }
                                StartedUpdate::AlreadyChecked => CheckView::Same,
                                StartedUpdate::Blocked(reason) => CheckView::Blocked { reason },
                            }
                        }
                    }
                }
            }
        };
        Ok(to_json(&view))
    }

    /// The reply to `POST /api/analysis/start-over`: moves the analysis file to the Trash, one
    /// this build cannot read included, and answers `{"trashed": "<where it went>"}`, or
    /// `{"trashed": null}` when there was no file. Refused while an analysis of this window is
    /// under way: its merge would write a new file as this one goes.
    fn start_analysis_over(&self) -> Result<Vec<u8>> {
        let (repo, runner) = self.repo_and_runner()?;
        if runner.analyzing() {
            return Err(Error::AnalysisRefused(
                "an analysis of this window is under way: wait for it, or stop it".to_owned(),
            ));
        }

        let trashed = analysis::start_over(&repo)?;

        Ok(to_json(&serde_json::json!({ "trashed": trashed })))
    }

    /// The reply to `DELETE /api/analysis?diagram=D3`: deletes the diagram, with the diagrams
    /// below its nodes, and returns the analysis left as `GET /api/analysis` does: placed, with
    /// the files not on the map.
    fn delete_diagram(&self, query: &str) -> Result<Vec<u8>> {
        let id = query_value(query, "diagram")
            .ok_or_else(|| Error::BadRequest("expected ?diagram=<diagram id>".to_owned()))?;
        let repo = self.repo()?;
        let left = analysis::delete(&repo, &id)?;

        Ok(to_json(&analysis::view(&repo, left)))
    }
}
