//! New issues, written by an agent: the engineer says what the issue is, a read-only run reads
//! the code and writes the title and the text, and Postil opens the issue on GitHub from that
//! reply. The page starts one with `POST /api/hub/issues` and follows it with
//! `GET /api/hub/issues/draft`.

use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;

use super::Site;
use super::http::{parse_body, query_value, to_json};
use crate::error::{Error, Result};
use crate::github::NewIssue;
use crate::hub::HubItem;
use crate::run::PlanRunRequest;
use crate::sync::lock;

/// What the header of an issue-writing run names as its plan: the run is a read-only side run
/// as a planner's is, shown among the runs and nowhere as work of its own.
const ISSUE_RUN: &str = "new-issue";

/// GitHub refuses a title longer than 256 characters.
const TITLE_MAX: usize = 240;

/// The title and the body the prompt's form shows. A reply that only repeats the form holds no
/// issue.
const FORM_TITLE: &str = "The title";
const FORM_BODY: &str = "The body";

/// The body of `POST /api/hub/issues`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WriteIssueRequest {
    repo: String,
    /// What the issue is, in the engineer's words.
    context: String,
    #[serde(default)]
    labels: Vec<String>,
}

/// The body of `POST /api/hub/issues/draft/stop`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StopIssueRequest {
    id: String,
}

/// How far a new issue has come.
#[derive(Debug)]
pub(super) enum IssueDraft {
    /// The agent is reading and writing; `run` once its run has a number.
    Writing {
        repo: String,
        run: Option<String>,
    },
    /// The agent's reply held an issue, which is not on GitHub yet.
    Written {
        repo: String,
        labels: Vec<String>,
        title: String,
        body: String,
    },
    /// `gh` is opening it.
    Opening,
    Done(Box<HubItem>),
    Failed(String),
}

impl Site {
    /// `POST /api/hub/issues`: starts the run that writes the issue, and replies with the id
    /// to follow it by.
    pub(super) fn hub_write_issue(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: WriteIssueRequest = parse_body(body, Error::BadRequest)?;
        let context = request.context.trim();
        if context.is_empty() {
            return Err(Error::BadRequest(
                "say what the issue is: the agent writes its title and text from that".to_owned(),
            ));
        }
        if !self.hub.holds_repo(&request.repo) {
            return Err(Error::BadRequest(format!(
                "repository is not in Hub: {}",
                request.repo
            )));
        }
        let settings = self.current_settings();
        let choice = Self::resolve_plan_agent(&settings, None, None, None)?;
        let runner = self.runner_for_repo(Path::new(&request.repo))?;

        let id = format!(
            "I{}",
            self.issue_draft_seq
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                + 1
        );
        lock(&self.issue_drafts).insert(
            id.clone(),
            IssueDraft::Writing {
                repo: request.repo.clone(),
                run: None,
            },
        );

        let drafts = Arc::clone(&self.issue_drafts);
        let hub_signal = Arc::clone(&self.signals.hub);
        let site = self.self_weak.get().cloned();
        let done_id = id.clone();
        let repo = request.repo.clone();
        let labels = request.labels.clone();
        let launched = runner.start_plan_run(PlanRunRequest {
            agent: choice,
            plan_id: ISSUE_RUN.to_owned(),
            title: format!("New issue: {}", first_words(context)),
            prompt: issue_prompt(context, &request.labels),
            memory: settings.team_memory(),
            fork: None,
            on_done: Box::new(move |_run, ok, reply, failure| {
                let next = match (ok, parse_issue(&reply)) {
                    (true, Some((title, body))) => IssueDraft::Written {
                        repo,
                        labels,
                        title,
                        body,
                    },
                    (true, None) => IssueDraft::Failed(
                        "the agent's reply held no issue to open; try again, or say more"
                            .to_owned(),
                    ),
                    (false, _) => IssueDraft::Failed(failure.unwrap_or_else(|| {
                        "the agent stopped before it wrote the issue".to_owned()
                    })),
                };
                {
                    // One stopped from the page is gone, and stays gone.
                    let mut drafts = lock(&drafts);
                    let Some(draft) = drafts.get_mut(&done_id) else {
                        return;
                    };
                    *draft = next;
                }
                // Opened from a thread of its own: `gh` takes seconds, and this is the run's.
                // Without it (a site that started no services) the page's next look opens it.
                if let Some(site) = site.and_then(|weak| weak.upgrade()) {
                    let opened = std::thread::Builder::new()
                        .name("postil-new-issue".to_owned())
                        .spawn(move || site.open_written_issue(&done_id));
                    drop(opened);
                }
                (hub_signal)();
            }),
        });
        match launched {
            Ok(run) => {
                if let Some(IssueDraft::Writing { run: at, .. }) =
                    lock(&self.issue_drafts).get_mut(&id)
                {
                    *at = Some(run);
                }
                Ok(to_json(&serde_json::json!({ "id": id })))
            }
            Err(error) => {
                lock(&self.issue_drafts).remove(&id);
                Err(error)
            }
        }
    }

    /// Opens on GitHub the issue the agent wrote, once: a second caller finds it being opened.
    fn open_written_issue(&self, id: &str) {
        let (repo, labels, title, body) = {
            let mut drafts = lock(&self.issue_drafts);
            let Some(draft) = drafts.get_mut(id) else {
                return;
            };
            if !matches!(draft, IssueDraft::Written { .. }) {
                return;
            }
            let IssueDraft::Written {
                repo,
                labels,
                title,
                body,
            } = std::mem::replace(draft, IssueDraft::Opening)
            else {
                return;
            };
            (repo, labels, title, body)
        };
        let use_memory = super::hub_routes::triages_with_memory(
            &self.current_settings(),
            self.memory.is_ready(),
        );
        let new = NewIssue {
            title: &title,
            body: &body,
            labels: &labels,
        };
        let next = match self.hub.create_issue(&repo, &new, use_memory) {
            Ok(mut item) => {
                self.attach_hub_pipelines(std::slice::from_mut(&mut item));
                IssueDraft::Done(Box::new(item))
            }
            // The text is not lost with the failure: the page shows it to be tried again.
            Err(error) => IssueDraft::Failed(format!("{error}\n\n# {title}\n\n{body}")),
        };
        if let Some(draft) = lock(&self.issue_drafts).get_mut(id) {
            *draft = next;
        }
        (self.signals.hub)();
    }

    /// `GET /api/hub/issues/draft?id=`: how far the issue has come. An end, done or failed, is
    /// told once.
    pub(super) fn hub_issue_draft(&self, query: &str) -> Result<Vec<u8>> {
        let id = query_value(query, "id")
            .ok_or_else(|| Error::BadRequest("expected ?id=<issue draft>".to_owned()))?;
        self.open_written_issue(&id);
        let mut drafts = lock(&self.issue_drafts);
        let unknown = || Error::BadRequest(format!("no issue is being written as {id}"));
        match drafts.get(&id).ok_or_else(unknown)? {
            IssueDraft::Writing { repo, run } => {
                let live = run
                    .as_deref()
                    .and_then(|run| self.live_runner_at(Path::new(repo))?.plan_run_live(run));
                let activity = live.map_or_else(
                    || "Starting the agent…".to_owned(),
                    |(_, activity)| activity,
                );
                Ok(to_json(&serde_json::json!({
                    "state": "writing",
                    "activity": activity,
                    "run": run,
                })))
            }
            IssueDraft::Written { .. } | IssueDraft::Opening => Ok(to_json(&serde_json::json!({
                "state": "writing",
                "activity": "Opening the issue on GitHub…",
            }))),
            IssueDraft::Done(_) | IssueDraft::Failed(_) => {
                let ended = drafts.remove(&id).ok_or_else(unknown)?;
                drop(drafts);
                Ok(match ended {
                    IssueDraft::Done(item) => to_json(&serde_json::json!({
                        "state": "done",
                        "item": item,
                        "hub": self.hub_view(),
                    })),
                    IssueDraft::Failed(error) => to_json(&serde_json::json!({
                        "state": "failed",
                        "error": error,
                    })),
                    _ => unreachable!("matched as ended above"),
                })
            }
        }
    }

    /// `POST /api/hub/issues/draft/stop`: forgets the issue and stops its run. One `gh` is
    /// already opening is opened all the same.
    pub(super) fn hub_stop_issue_draft(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: StopIssueRequest = parse_body(body, Error::BadRequest)?;
        let stopped = lock(&self.issue_drafts).remove(&request.id);
        if let Some(IssueDraft::Writing {
            repo,
            run: Some(run),
        }) = stopped
            && let Some(runner) = self.live_runner_at(Path::new(&repo))
        {
            drop(runner.cancel(&run));
        }
        Ok(to_json(&serde_json::json!({ "ok": true })))
    }
}

/// The start of what the engineer wrote, to name the run by.
fn first_words(context: &str) -> String {
    let line = context.lines().next().unwrap_or_default().trim();
    let mut words: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        words.push('…');
    }
    words
}

/// What the agent is asked: to read, and to end its reply with the issue between marks.
fn issue_prompt(context: &str, labels: &[String]) -> String {
    let labels = if labels.is_empty() {
        String::new()
    } else {
        format!(
            "\nThe engineer labels it: {}. Do not repeat the labels in the text.\n",
            labels.join(", ")
        )
    };
    format!(
        "You are writing a GitHub issue for this repository. Below, the engineer explains what \
the issue is. Read the code to understand it: where it happens, why, and what it touches. You \
only read: change no file, and run nothing that writes.

Then write the issue for a reader who has seen neither this explanation nor the code:

- A title: one line of at most 80 characters, specific, with no full stop at its end and no \
prefix such as `Bug:`.
- A body in GitHub Markdown, with the sections that apply and no others: what is wrong or \
wanted, and why it matters; where it is in the code, as `path:line` references you have \
opened; what you verified by reading and what you only suspect, told apart; the steps to \
reproduce a defect; and what done looks like, as a short checklist.

Keep to what the engineer says and what the code shows: invent no fact, person, version or \
date. Write no greeting and no signature. Do not open the issue yourself and do not run \
`gh`: Postil opens it from your reply.
{labels}
End your reply with exactly this form, and nothing after it:

<issue>
<title>{FORM_TITLE}</title>
<body>
{FORM_BODY}
</body>
</issue>

## The engineer's explanation

{context}
"
    )
}

/// The title and the body of the issue a reply ends with, or `None` when it holds none: the
/// last `<issue>` of the reply, whose body runs to the last `</body>` so that the Markdown may
/// hold one of its own.
fn parse_issue(reply: &str) -> Option<(String, String)> {
    let issue = &reply[reply.rfind("<issue>")? + "<issue>".len()..];
    let title_from = issue.find("<title>")? + "<title>".len();
    let title_len = issue[title_from..].find("</title>")?;
    let after_title = title_from + title_len + "</title>".len();
    let rest = &issue[after_title..];
    let body_from = rest.find("<body>")? + "<body>".len();
    let body_to = rest.rfind("</body>").filter(|&to| to >= body_from)?;

    let title: String = issue[title_from..title_from + title_len]
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let title: String = title.chars().take(TITLE_MAX).collect();
    let body = rest[body_from..body_to].trim();
    if title.is_empty() || body.is_empty() || (title == FORM_TITLE && body == FORM_BODY) {
        return None;
    }
    Some((title, body.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::{first_words, issue_prompt, parse_issue};

    #[test]
    fn the_issue_is_the_last_one_of_the_reply_and_its_body_may_hold_markup() {
        let reply = "I read `ui/app.js`. An example of the form: <issue><title>x</title>\n\
<body>y</body></issue>\n\nHere it is.\n\n<issue>\n<title>  Book titles are\n written as HTML </title>\n\
<body>\n## What is wrong\n\nThe list writes `<body>` text as markup: `</body>` closes it.\n\n\
- [ ] Escaped\n</body>\n</issue>\n";
        let (title, body) = parse_issue(reply).unwrap();
        assert_eq!(title, "Book titles are written as HTML");
        assert_eq!(
            body,
            "## What is wrong\n\nThe list writes `<body>` text as markup: `</body>` closes \
it.\n\n- [ ] Escaped"
        );
    }

    #[test]
    fn a_reply_without_a_whole_issue_holds_none() {
        for reply in [
            "",
            "The fee is never capped.",
            "<issue><title>Only a title</title></issue>",
            "<issue><title></title><body>Text</body></issue>",
            "<issue><title>Title</title><body>  \n</body></issue>",
            "<issue><body>Text</body><title>Late</title></issue>",
            "<title>No issue</title><body>Text</body>",
            // The prompt's own form, said back.
            "<issue>\n<title>The title</title>\n<body>\nThe body\n</body>\n</issue>",
        ] {
            assert_eq!(parse_issue(reply), None, "{reply}");
        }
    }

    #[test]
    fn a_title_longer_than_github_takes_is_cut_at_a_character() {
        let long = "é".repeat(300);
        let reply = format!("<issue><title>{long}</title><body>Text</body></issue>");
        let (title, _) = parse_issue(&reply).unwrap();
        assert_eq!(title.chars().count(), 240);
    }

    #[test]
    fn the_prompt_ends_with_what_the_engineer_said_and_names_the_labels() {
        let prompt = issue_prompt("The fee is never capped.", &["bug".to_owned()]);
        assert!(prompt.ends_with("The fee is never capped.\n"), "{prompt}");
        assert!(prompt.contains("labels it: bug."), "{prompt}");
        assert!(!issue_prompt("x", &[]).contains("labels it"));
    }

    #[test]
    fn the_run_is_named_by_the_first_line_cut_short() {
        assert_eq!(first_words("Short\nmore"), "Short");
        let long = "a".repeat(80);
        assert_eq!(first_words(&long), format!("{}…", "a".repeat(60)));
    }
}
