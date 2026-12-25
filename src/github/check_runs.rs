//! Which entries of a pull request's checks count. GitHub lists one check again for every run of
//! its workflow on the commit, and `gh` leaves out what started each: run again by the same event,
//! the newest is how the check stands; run by a push and by the pull request, both count.

use std::collections::HashMap;

use serde_json::Value;

use super::{CheckOutcome, text};
use crate::hub::blocked::RepoId;

/// Where an entry's source is put: the app that ran it and the event that started it.
const SOURCE: &str = "postilSource";
/// The most pull requests asked about in one query, and the most checks of each: what one page
/// holds, as `gh` reads them.
const MAX_ASKED: usize = 20;
const MAX_CHECKS: usize = 100;

/// Puts its source on each check of `prs`, `gh`'s pull requests of one repository, that did not
/// pass and has a later run which stands differently. `ask(host, query)` runs a GraphQL query and
/// gives GitHub's reply, or `None`; it is not run when nothing needs it. Unread, such a failure is
/// not known to count ([`awaits_source`]).
pub(super) fn name_sources(prs: &mut [Value], ask: impl Fn(&str, &str) -> Option<Value>) {
    let mut unsure: Vec<&mut Value> = prs.iter_mut().filter(|pr| needs_sources(pr)).collect();
    let Some(repo) = unsure
        .first()
        .and_then(|pr| RepoId::of_url(&text(pr, "url")))
    else {
        return;
    };

    for asked in unsure.chunks_mut(MAX_ASKED) {
        name_sources_of(asked, &repo, &ask);
    }
}

fn name_sources_of(
    asked: &mut [&mut Value],
    repo: &RepoId,
    ask: impl Fn(&str, &str) -> Option<Value>,
) {
    let (host, owner, name) = repo.parts();
    let mut query = format!("query {{ repository(owner: \"{owner}\", name: \"{name}\") {{");
    for number in asked.iter().filter_map(|pr| pr["number"].as_u64()) {
        query.push_str(&format!(
            " p{number}: pullRequest(number: {number}) {{ commits(last: 1) {{ nodes {{ commit {{ \
             statusCheckRollup {{ contexts(first: {MAX_CHECKS}) {{ nodes {{ ... on CheckRun {{ \
             name detailsUrl checkSuite {{ app {{ slug }} workflowRun {{ event }} }} \
             }} }} }} }} }} }} }} }}"
        ));
    }
    query.push_str(" } }");
    let Some(reply) = ask(host, &query) else {
        return;
    };

    for pr in asked {
        let alias = format!("p{}", pr["number"]);
        let commit = &reply["data"]["repository"][&alias]["commits"]["nodes"][0]["commit"];
        let runs = commit["statusCheckRollup"]["contexts"]["nodes"].as_array();
        let sources: HashMap<(String, String), String> = runs
            .into_iter()
            .flatten()
            .map(|run| {
                let suite = &run["checkSuite"];
                let app = text(&suite["app"], "slug");
                let event = text(&suite["workflowRun"], "event");

                (run_of(run), format!("{app}/{event}"))
            })
            .collect();
        let checks = pr
            .get_mut("statusCheckRollup")
            .and_then(Value::as_array_mut);
        for check in checks.into_iter().flatten() {
            if let Some(source) = sources.get(&run_of(check)) {
                check[SOURCE] = Value::from(source.as_str());
            }
        }
    }
}

/// What tells one run of a check from another.
fn run_of(run: &Value) -> (String, String) {
    (text(run, "name"), text(run, "detailsUrl"))
}

/// The GitHub Actions run `check` is a job of, from its page's address; empty for another app's.
fn actions_run(check: &Value) -> String {
    let url = text(check, "detailsUrl");
    let run = url.split_once("/actions/runs/").map(|(_, rest)| rest);

    run.and_then(|rest| rest.split('/').next())
        .unwrap_or_default()
        .to_owned()
}

/// Whether `later` is a run of the check `entry` is of that started after it, by their names: two
/// jobs of one name in one Actions run are two checks.
fn runs_again(entry: &Value, later: &Value) -> bool {
    let of = |entry: &Value| ["name", "workflowName"].map(|key| text(entry, key));
    // One queued has no start yet, or the year 1: it is the newest.
    let started = |entry: &Value| {
        let at = text(entry, "startedAt");

        (at.is_empty() || at.starts_with("0001"), at)
    };
    let run = actions_run(entry);

    !text(entry, "name").is_empty()
        && of(entry) == of(later)
        && (run.is_empty() || run != actions_run(later))
        && started(later) > started(entry)
}

fn failed(check: &Value) -> bool {
    CheckOutcome::of(&text(check, "conclusion")) == CheckOutcome::Failed
}

/// Whether a check of `pr` failed, or ended with no result, and a later run of it stands
/// differently: whether that run is in its place turns on what started each.
fn needs_sources(pr: &Value) -> bool {
    let checks = pr["statusCheckRollup"].as_array();
    let checks = checks.map_or(&[][..], Vec::as_slice);
    let conclusion = |check: &Value| text(check, "conclusion");

    checks
        .iter()
        .filter(|check| {
            failed(check) || matches!(conclusion(check).as_str(), "CANCELLED" | "STALE")
        })
        .any(|check| {
            checks
                .iter()
                .any(|later| runs_again(check, later) && conclusion(check) != conclusion(later))
        })
}

/// The entries of a pull request's `rollup` that count, in GitHub's order: of a check run again
/// on the same commit by the same event, only the one started last. One whose source is not known
/// ([`name_sources`]) is kept.
pub(super) fn latest_checks(rollup: Option<&Value>) -> Vec<&Value> {
    let entries = rollup.and_then(Value::as_array);
    let entries = entries.map_or(&[][..], Vec::as_slice);
    let replaced = |entry: &Value| {
        let source = text(entry, SOURCE);

        !source.is_empty()
            && entries
                .iter()
                .any(|later| text(later, SOURCE) == source && runs_again(entry, later))
    };

    entries.iter().filter(|entry| !replaced(entry)).collect()
}

/// Whether `entry` of `entries` failed, a later run of it did not, and what started them could not
/// be read: whether the failure counts is not known yet.
pub(super) fn awaits_source(entry: &Value, entries: &[&Value]) -> bool {
    failed(entry)
        && text(entry, SOURCE).is_empty()
        && entries
            .iter()
            .any(|later| runs_again(entry, later) && !failed(later))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::github::{parse_checks, summarize_checks};

    fn run(id: u8, workflow: &str, started: &str, conclusion: &str) -> Value {
        json!({
            "name": "test",
            "workflowName": workflow,
            "detailsUrl": format!("https://github.com/o/r/actions/runs/{id}/job/{id}"),
            "startedAt": started,
            "status": if conclusion.is_empty() { "QUEUED" } else { "COMPLETED" },
            "conclusion": conclusion,
        })
    }

    /// What `runs` come to, `events` having started them, or not known.
    fn stands(runs: &[Value], events: Option<&[&str]>) -> (String, usize) {
        let mut prs = [json!({
            "number": 7,
            "url": "https://github.com/o/r/pull/7",
            "statusCheckRollup": runs,
        })];
        name_sources(&mut prs, |host, query| {
            assert_eq!(host, "github.com");
            assert!(query.contains("p7: pullRequest(number: 7)"), "{query}");
            let nodes: Vec<Value> = events?
                .iter()
                .zip(runs)
                .map(|(event, run)| {
                    json!({
                        "name": run["name"],
                        "detailsUrl": run["detailsUrl"],
                        "checkSuite": {
                            "app": { "slug": "github-actions" },
                            "workflowRun": { "event": event },
                        },
                    })
                })
                .collect();
            let commit = json!({ "statusCheckRollup": { "contexts": { "nodes": nodes } } });

            Some(json!({ "data": { "repository": {
                "p7": { "commits": { "nodes": [{ "commit": commit }] } },
            } } }))
        });
        let rollup = prs[0].get("statusCheckRollup");

        (summarize_checks(rollup), parse_checks(rollup).len())
    }

    #[test]
    fn only_the_newest_result_of_a_check_run_again_by_the_same_event_counts() {
        let failed = run(1, "CI", "2026-01-01T10:00:00Z", "FAILURE");
        let passed = run(2, "CI", "2026-01-01T11:00:00Z", "SUCCESS");
        let queued = run(3, "CI", "0001-01-01T00:00:00Z", "");
        let nightly = run(4, "Nightly", "2026-01-01T09:00:00Z", "FAILURE");
        let same = Some(["pull_request"; 2].as_slice());
        let says = |state: &str, count: usize| (state.to_owned(), count);

        let runs = [passed.clone(), failed.clone()];
        assert_eq!(stands(&runs, same), says("passing", 1));
        // An older pass is in no doubt: nothing is asked, and the run queued again says it all.
        assert_eq!(stands(&[queued, passed.clone()], same), says("pending", 2));
        assert_eq!(stands(&[nightly, passed], same), says("failing", 2));

        // A push's failure is not put right by the pull request's pass.
        assert_eq!(
            stands(&runs, Some(&["pull_request", "push"])),
            says("failing", 2)
        );
        // Not told what started them: no failure is made of it, nor a pass, until it is read.
        assert_eq!(stands(&runs, None), says("pending", 2));
        assert_eq!(stands(&[failed.clone(), failed], None), says("failing", 2));
    }

    #[test]
    fn two_jobs_of_one_name_in_one_run_are_two_checks() {
        let failed = run(1, "CI", "2026-01-01T10:00:00Z", "FAILURE");
        let mut passed = run(2, "CI", "2026-01-01T11:00:00Z", "SUCCESS");
        passed["detailsUrl"] = json!("https://github.com/o/r/actions/runs/1/job/2");
        let same = Some(["push"; 2].as_slice());

        assert_eq!(stands(&[failed, passed], same), ("failing".to_owned(), 2));
    }

    #[test]
    fn every_pull_request_in_doubt_is_asked_about() {
        let checks = [
            run(1, "CI", "2026-01-01T10:00:00Z", "FAILURE"),
            run(2, "CI", "2026-01-01T11:00:00Z", "SUCCESS"),
        ];
        let mut prs: Vec<Value> = (1..=45)
            .map(|number| {
                json!({
                    "number": number,
                    "url": format!("https://github.com/o/r/pull/{number}"),
                    "statusCheckRollup": checks,
                })
            })
            .collect();
        let asked = std::cell::Cell::new(0);
        name_sources(&mut prs, |_, query| {
            asked.set(asked.get() + query.matches("pullRequest(").count());

            None
        });

        assert_eq!(asked.get(), 45);
    }
}
