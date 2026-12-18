//! New issues, written by an agent: the engineer says what the issue is, a read-only run reads
//! the code and writes the title and the text, and Postil opens the issue on GitHub from that
//! reply. The page starts one with `POST /api/hub/issues`, follows it with
//! `GET /api/hub/issues/draft`, finds the ones under way again after a reload with
//! `GET /api/hub/issues/drafts`, and stops or forgets one with
//! `POST /api/hub/issues/draft/stop`.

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

/// GitHub refuses a title longer than 256 characters, and a body longer than 65536.
const TITLE_MAX: usize = 240;
const BODY_MAX: usize = 65_000;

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

/// A new issue on its way: what was said of it, and how far it has come. It is kept until the
/// page that follows it says it has seen its end, so a lost answer loses nothing.
#[derive(Debug)]
pub(super) struct IssueDraft {
    repo: String,
    /// What the engineer said, which a page loaded meanwhile shows the lane by.
    said: String,
    /// When it was asked for, in seconds.
    since: u64,
    state: DraftState,
}

#[derive(Debug)]
enum DraftState {
    /// The agent is reading and writing; `run` once its run has a number.
    Writing {
        run: Option<String>,
    },
    /// The agent's reply held an issue, which is not on GitHub yet.
    Written {
        labels: Vec<String>,
        title: String,
        body: String,
    },
    /// `gh` is opening it.
    Opening,
    /// Opened; `unlabelled` when GitHub took it only without its labels.
    Done {
        item: Box<HubItem>,
        unlabelled: bool,
    },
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
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs());
        lock(&self.issue_drafts).insert(
            id.clone(),
            IssueDraft {
                repo: request.repo.clone(),
                said: context.to_owned(),
                since,
                state: DraftState::Writing { run: None },
            },
        );

        let drafts = Arc::clone(&self.issue_drafts);
        let hub_signal = Arc::clone(&self.signals.hub);
        let site = self.self_weak.get().cloned();
        let done_id = id.clone();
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
                    (true, Some((title, body))) => DraftState::Written {
                        labels,
                        title,
                        body,
                    },
                    (true, None) => DraftState::Failed(
                        "the agent's reply held no issue to open; try again, or say more"
                            .to_owned(),
                    ),
                    (false, _) => DraftState::Failed(failure.unwrap_or_else(|| {
                        "the agent stopped before it wrote the issue".to_owned()
                    })),
                };
                {
                    // One stopped from the page is gone, and stays gone.
                    let mut drafts = lock(&drafts);
                    let Some(draft) = drafts.get_mut(&done_id) else {
                        return;
                    };
                    draft.state = next;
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
                if let Some(IssueDraft {
                    state: DraftState::Writing { run: at },
                    ..
                }) = lock(&self.issue_drafts).get_mut(&id)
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
            if !matches!(draft.state, DraftState::Written { .. }) {
                return;
            }
            let DraftState::Written {
                labels,
                title,
                body,
            } = std::mem::replace(&mut draft.state, DraftState::Opening)
            else {
                return;
            };
            (draft.repo.clone(), labels, title, body)
        };
        let use_memory = super::hub_routes::triages_with_memory(
            &self.current_settings(),
            self.memory.is_ready(),
        );
        let open = |labels: &[String]| {
            let new = NewIssue {
                title: &title,
                body: &body,
                labels,
            };
            self.hub.create_issue(&repo, &new, use_memory)
        };
        let mut unlabelled = false;
        let mut opened = open(&labels);
        // A label the repository does not have refuses the whole issue, before it is made:
        // the issue is worth more than its labels, and the page says they are missing.
        if let Err(error) = &opened
            && !labels.is_empty()
            && error.to_string().to_lowercase().contains("label")
        {
            unlabelled = true;
            opened = open(&[]);
        }
        let next = match opened {
            Ok(mut item) => {
                self.attach_hub_pipelines(std::slice::from_mut(&mut item));
                DraftState::Done {
                    item: Box::new(item),
                    unlabelled,
                }
            }
            Err(error) => DraftState::Failed(error.to_string()),
        };
        if let Some(draft) = lock(&self.issue_drafts).get_mut(id) {
            draft.state = next;
        }
        (self.signals.hub)();
    }

    /// `GET /api/hub/issues/drafts`: the issues on their way, for a page loaded meanwhile to
    /// follow again.
    pub(super) fn hub_issue_drafts(&self) -> Vec<u8> {
        let drafts = lock(&self.issue_drafts);
        let mut list: Vec<_> = drafts
            .iter()
            .map(|(id, draft)| {
                serde_json::json!({
                    "id": id,
                    "repo": draft.repo,
                    "said": draft.said,
                    "since": draft.since,
                })
            })
            .collect();
        list.sort_by_key(|draft| draft["since"].as_u64());
        to_json(&serde_json::json!({ "drafts": list }))
    }

    /// `GET /api/hub/issues/draft?id=`: how far the issue has come. Its end, done or failed, is
    /// told for as long as the page has not forgotten it (`hub_stop_issue_draft`).
    pub(super) fn hub_issue_draft(&self, query: &str) -> Result<Vec<u8>> {
        let id = query_value(query, "id")
            .ok_or_else(|| Error::BadRequest("expected ?id=<issue draft>".to_owned()))?;
        self.open_written_issue(&id);
        let unknown = || Error::BadRequest(format!("no issue is being written as {id}"));
        // What the run is doing is asked with the drafts' lock let go: the run's end takes it.
        let writing = {
            let drafts = lock(&self.issue_drafts);
            match &drafts.get(&id).ok_or_else(unknown)?.state {
                DraftState::Writing { run } => Some((drafts[&id].repo.clone(), run.clone())),
                DraftState::Written { .. } | DraftState::Opening => {
                    return Ok(to_json(&serde_json::json!({
                        "state": "writing",
                        "activity": "Opening the issue on GitHub…",
                    })));
                }
                DraftState::Done { item, unlabelled } => {
                    let reply = serde_json::json!({
                        "state": "done",
                        "item": item,
                        "unlabelled": unlabelled,
                    });
                    drop(drafts);
                    let mut reply = reply;
                    reply["hub"] =
                        serde_json::to_value(self.hub_view()).unwrap_or(serde_json::Value::Null);
                    return Ok(to_json(&reply));
                }
                DraftState::Failed(error) => {
                    return Ok(to_json(&serde_json::json!({
                        "state": "failed",
                        "error": error,
                    })));
                }
            }
        };
        let (repo, run) = writing.ok_or_else(unknown)?;
        let live = run
            .as_deref()
            .and_then(|run| self.live_runner_at(Path::new(&repo))?.plan_run_live(run));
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

    /// `POST /api/hub/issues/draft/stop`: stops the issue's run and forgets the issue, or
    /// forgets one that has ended. One `gh` is already opening is opened all the same, and
    /// kept: the reply says so, `{"opening": true}`.
    pub(super) fn hub_stop_issue_draft(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: StopIssueRequest = parse_body(body, Error::BadRequest)?;
        let stopped = {
            let mut drafts = lock(&self.issue_drafts);
            if matches!(
                drafts.get(&request.id).map(|draft| &draft.state),
                Some(DraftState::Opening)
            ) {
                return Ok(to_json(&serde_json::json!({ "opening": true })));
            }
            drafts.remove(&request.id)
        };
        if let Some(IssueDraft {
            repo,
            state: DraftState::Writing { run: Some(run) },
            ..
        }) = stopped
            && let Some(runner) = self.live_runner_at(Path::new(&repo))
        {
            drop(runner.cancel(&run));
        }
        Ok(to_json(&serde_json::json!({ "opening": false })))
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

/// What the agent is asked: to read, and to end its reply with the issue between marks. The
/// marks are told, not shown as a form: a reply that says its instructions back holds no issue.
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
End your reply with the issue between marks, and nothing after them. Write `<issue>` on a \
line of its own; on the next line the title between `<title>` and `</title>`; then `<body>` \
on a line of its own, the body under it, and `</body>` on a line of its own; and last \
`</issue>` on a line of its own.

## The engineer's explanation

{context}
"
    )
}

/// The title and the body of the issue a reply holds, or `None` when it holds none. The issue
/// starts at the first `<issue>` that a title and a body follow, with nothing but space between
/// the marks, so that neither a mention of the marks before it nor one in its body is taken for
/// it; its body runs to the last `</body>`, so that the Markdown may hold one of its own.
fn parse_issue(reply: &str) -> Option<(String, String)> {
    const OPEN: &str = "<issue>";
    let mut from = 0;
    while let Some(at) = reply[from..].find(OPEN) {
        from += at + OPEN.len();
        if let Some(found) = issue_at(&reply[from..]) {
            return Some(found);
        }
    }
    None
}

/// The issue whose `<issue>` mark `rest` follows, if a whole one does.
fn issue_at(rest: &str) -> Option<(String, String)> {
    let rest = rest.trim_start().strip_prefix("<title>")?;
    let (title, rest) = rest.split_once("</title>")?;
    let rest = rest.trim_start().strip_prefix("<body>")?;
    let body = rest[..rest.rfind("</body>")?].trim();

    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = title.chars().take(TITLE_MAX).collect();
    if title.is_empty() || body.is_empty() {
        return None;
    }
    let mut cut: String = body.chars().take(BODY_MAX).collect();
    if cut.len() < body.len() {
        cut.push_str("\n\n_The text was longer than GitHub takes, and is cut here._");
    }
    Some((title, cut))
}

#[cfg(test)]
mod tests {
    use super::{BODY_MAX, first_words, issue_prompt, parse_issue};

    #[test]
    fn the_issue_is_the_first_whole_one_and_its_body_may_hold_the_marks() {
        let reply = "I read `ui/app.js`. The marks are `<issue>` and `<title>`.\n\n<issue>\n\
<title>  Book titles are\n written as HTML </title>\n<body>\n## What is wrong\n\nThe list \
writes `<body>` text as markup: `</body>` closes it. A reply is read for `<issue>`, as in\n\n\
<issue>\n<title>The title</title>\n<body>\nThe body\n</body>\n</issue>\n\n- [ ] Escaped\n\
</body>\n</issue>\nThat is all.";
        let (title, body) = parse_issue(reply).unwrap();
        assert_eq!(title, "Book titles are written as HTML");
        assert!(body.starts_with("## What is wrong"), "{body}");
        assert!(body.contains("<title>The title</title>"), "{body}");
        assert!(body.ends_with("- [ ] Escaped"), "{body}");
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
            "<issue> is the mark, then <title>Title</title><body>Text</body>",
        ] {
            assert_eq!(parse_issue(reply), None, "{reply}");
        }
        // The instructions said back are no issue, and one after them is.
        let prompt = issue_prompt("The fee is never capped.", &[]);
        assert_eq!(parse_issue(&prompt), None);
        let after = format!("{prompt}\n<issue><title>Fee</title><body>Uncapped</body></issue>");
        assert_eq!(
            parse_issue(&after),
            Some(("Fee".to_owned(), "Uncapped".to_owned()))
        );
    }

    #[test]
    fn a_title_and_a_body_longer_than_github_takes_are_cut_at_a_character() {
        let long = "é".repeat(300);
        let text = "ü".repeat(BODY_MAX + 10);
        let reply = format!("<issue><title>{long}</title><body>{text}</body></issue>");
        let (title, body) = parse_issue(&reply).unwrap();
        assert_eq!(title.chars().count(), 240);
        assert!(body.starts_with(&"ü".repeat(BODY_MAX)));
        assert!(
            body.ends_with("is cut here._"),
            "{}",
            &body[body.len() - 80..]
        );
        assert!(body.chars().count() < 65_536);
        let short = "<issue><title>T</title><body>Whole</body></issue>";
        assert_eq!(parse_issue(short).unwrap().1, "Whole");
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
