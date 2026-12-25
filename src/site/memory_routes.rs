//! The routes of the team memory: `/api/memory` and those under it.

use wry::http::{Method, Request};

use super::Site;
use super::http::{
    Reply, again, given, not_found, on, parse_body, query_param, query_value, to_json,
};
use super::views::{DraftReply, DraftRequest, JoinBundleBody};
use crate::definitions::FileDefinitions;
use crate::error::{Error, Result};
use crate::memory::{Marks, MemoryId, RememberRequest, UpgradeS3Request};
use crate::notes;

impl Site {
    /// The replies to `/api/memory` and the routes under it, as [`Site::respond`] gives them: a
    /// memory, a recall, Refresh, a draft and a remember, a connection to hippius-mem, a new
    /// check of it and a trial vault's set up. Each answers at once with what is known, and the
    /// work runs in the background (`memory.rs`, and the draft run, `run.rs`).
    /// Takes the whole request so that dispatch stays one line: `respond` is at clippy's
    /// length limit.
    pub(super) fn respond_memory(&self, request: &Request<Vec<u8>>) -> Reply {
        let method = request.method();
        let query = request.uri().query().unwrap_or("");
        match request.uri().path() {
            "/api/memory" => on(method, &Method::GET, "GET ?id=mem_...", || {
                self.memory_detail(query)
            }),
            "/api/memory/history" => on(method, &Method::GET, "GET ?id=mem_...", || {
                self.memory_history(query)
            }),
            "/api/memory/recall" => on(
                method,
                &Method::GET,
                "GET ?path=<path>&node=<node label>, ?run=R1, or ?text=<query>",
                || self.memory_recall(query),
            ),
            "/api/memory/marks" => on(method, &Method::GET, "GET ?path=<path>", || {
                self.memory_marks(query)
            }),
            "/api/memory/draft" => on(method, &Method::POST, "POST {\"note\": \"N1\"}", || {
                self.memory_draft(request.body())
            }),
            "/api/memory/remember" => on(
                method,
                &Method::POST,
                "POST {\"note\": \"N1\", \"noteType\": ..., \"summary\": ..., \"body\": ..., \
                     \"scope\": \"repo\" or \"global\", \"path\": <a file, or none>}",
                || self.memory_remember(request.body(), again(request)),
            ),
            "/api/memory/refresh" => on(method, &Method::POST, "POST with no body", || {
                self.memory_refresh(again(request))
            }),
            "/api/memory/connect" => on(method, &Method::POST, "POST with no body", || {
                self.memory.connect().map(|reply| to_json(&reply))
            }),
            "/api/memory/check" => on(method, &Method::POST, "POST with no body", || {
                self.memory.check().map(|()| self.settings())
            }),
            "/api/memory/setup" => on(method, &Method::POST, "POST with no body", || {
                self.memory.setup().map(|()| self.settings())
            }),
            "/api/memory/upgrade" => on(
                method,
                &Method::POST,
                "POST {\"bucket\": ..., \"accessKeyId\": ..., \"secretAccessKey\": ...}",
                || self.memory_upgrade_s3(request.body()),
            ),
            "/api/memory/join" => on(method, &Method::POST, "POST {\"bundle\": ...}", || {
                self.memory_join_bundle(request.body())
            }),
            _ => not_found(),
        }
    }

    /// The recall for the open file (`?path=`, with the selected node's label as `?node=`), for
    /// the thread that ends with a run (`?run=`): its prompt and changed paths, or for a text
    /// (`?text=`), a draft's summary, which the Remember dialog checks for duplicates.
    fn memory_recall(&self, query: &str) -> Result<Vec<u8>> {
        if let Some(text) = query_value(query, "text") {
            if text.trim().is_empty() {
                return Err(Error::BadRequest(
                    "expected ?text=<a query that is not blank>".to_owned(),
                ));
            }

            self.repo()?;

            return Ok(to_json(&self.memory.recall_run(text)?));
        }

        if let Some(run) = query_value(query, "run") {
            // The runner holds no lock once this returns: memory is never waited on with a
            // run's lock held.
            let text = self.runner()?.recall_query(&run)?;

            return Ok(to_json(&self.memory.recall_run(text)?));
        }

        let path = query_value(query, "path").ok_or_else(|| {
            Error::BadRequest(
                "expected ?path=<percent-encoded path>, ?run=<run id> or ?text=<query>".to_owned(),
            )
        })?;
        self.repo()?.check_path(&path)?;

        let node = query_param(query, "node")?.filter(|label| !label.is_empty());

        Ok(to_json(&self.memory.recall_file(&path, node.as_deref())?))
    }

    /// The memories tied to the file `?path=`, each with the line that defines what it names
    /// (docs/review-assist.md, "Marks in the code"). The lines are read from the file at each
    /// ask, so they follow an edit while the memories are kept.
    fn memory_marks(&self, query: &str) -> Result<Vec<u8>> {
        let path = given(query, "path", "<percent-encoded path>")?;
        let repo = self.repo()?;
        repo.check_path(&path)?;

        let reply = self.memory.tied_to(&path)?.map(|recall| {
            Marks::new(recall, || {
                repo.inside(&path)
                    .map_or_default(|full| FileDefinitions::read(&path, &full))
            })
        });

        Ok(to_json(&reply))
    }

    /// Memory `?id=` whole.
    fn memory_detail(&self, query: &str) -> Result<Vec<u8>> {
        self.repo()?;
        let id = given(query, "id", "mem_...")?;
        Ok(to_json(&self.memory.detail(MemoryId::parse(&id)?)?))
    }

    /// The history of memory `?id=`.
    fn memory_history(&self, query: &str) -> Result<Vec<u8>> {
        self.repo()?;
        let id = given(query, "id", "mem_...")?;
        Ok(to_json(&self.memory.history(MemoryId::parse(&id)?)?))
    }

    fn memory_refresh(&self, again: bool) -> Result<Vec<u8>> {
        self.repo()?;
        Ok(to_json(&self.memory.refresh(again)?))
    }

    /// The reply to `POST /api/memory/draft` (docs/review-assist.md, "Postil writes memory"):
    /// starts a draft run in the thread the note was sent in ([`Runner::draft`]), with the
    /// settings' choice for the agent that ran its latest turn should a fresh one start; or,
    /// when the note was never sent or its thread ended, the note's text alone, and no run.
    fn memory_draft(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: DraftRequest = parse_body(body, Error::BadRequest)?;
        let (repo, runner) = self.repo_and_runner()?;
        let source = notes::draft_source(&repo, &request.note)?;
        let tip = match &source.run {
            Some(run) => runner.thread_tip(run)?,
            None => None,
        };
        let Some(of) = tip else {
            return Ok(to_json(&DraftReply::Fallback { body: source.body }));
        };
        let agent = self
            .current_settings()
            .chosen_agent(&runner.agent_of(&of)?)?;
        let run = runner.draft(&of, agent, &source.quoted)?;

        Ok(to_json(&DraftReply::Run {
            run,
            fallback: source.body,
        }))
    }

    /// The reply to `POST /api/memory/remember`: the write, checked here and then queued for
    /// the memory thread ([`Memory::remember`]), as far as it is known.
    fn memory_remember(&self, body: &[u8], again: bool) -> Result<Vec<u8>> {
        let request: RememberRequest = parse_body(body, Error::BadRequest)?;
        let repo = self.repo()?;
        let job = request.into_job(&repo)?;

        Ok(to_json(&self.memory.remember(job, again)?))
    }

    fn memory_upgrade_s3(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: UpgradeS3Request = parse_body(body, Error::BadRequest)?;
        self.memory.upgrade_s3(request)?;
        Ok(self.settings())
    }

    fn memory_join_bundle(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: JoinBundleBody = parse_body(body, Error::BadRequest)?;
        self.memory.join_bundle(request.bundle)?;
        Ok(self.settings())
    }
}
