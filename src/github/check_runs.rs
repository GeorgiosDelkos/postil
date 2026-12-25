//! Which entries of a pull request's checks count. GitHub lists one check again for every run of
//! its workflow on the commit, and `gh` leaves out what started each: run again by the same event,
//! the newest is how the check stands; run by a push and by the pull request, both count.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::text;
use crate::hub::blocked::RepoId;

/// Where an entry's source is put: the app that ran it and the event that started it.
const SOURCE: &str = "postilSource";
/// The most pull requests asked about in one fetch, and the most checks of each: what one page
/// holds, as `gh` reads them.
const MAX_ASKED: usize = 20;
const MAX_CHECKS: usize = 100;

/// Puts its source on each check of `prs`, `gh`'s pull requests of one repository, that has two
/// results of one name that differ. `ask(host, query)` runs a GraphQL query and gives GitHub's
/// reply, or `None`; it is not run when nothing needs it. Unread, both results count.
pub(super) fn name_sources(prs: &mut [Value], ask: impl FnOnce(&str, &str) -> Option<Value>) {
    let asked: Vec<&mut Value> = prs
        .iter_mut()
        .filter(|pr| has_two_results(pr))
        .take(MAX_ASKED)
        .collect();
    let Some(repo) = asked
        .first()
        .and_then(|pr| RepoId::of_url(&text(pr, "url")))
    else {
        return;
    };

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

/// Whether two checks of `pr` have one name and workflow, and stand differently.
fn has_two_results(pr: &Value) -> bool {
    let checks = pr["statusCheckRollup"].as_array();
    let mut stands: HashMap<[String; 2], HashSet<[String; 2]>> = HashMap::new();
    for check in checks.into_iter().flatten() {
        let of = |keys: [&str; 2]| keys.map(|key| text(check, key));
        if !text(check, "name").is_empty() {
            let stand = of(["status", "conclusion"]);
            stands
                .entry(of(["name", "workflowName"]))
                .or_default()
                .insert(stand);
        }
    }

    stands.values().any(|stands| stands.len() > 1)
}

/// The entries of a pull request's `rollup` that count, in GitHub's order: of a check run again
/// on the same commit by the same event, only the one started last. One whose source is not known
/// ([`name_sources`]) counts, as it may be what fails.
pub(super) fn latest_checks(rollup: Option<&Value>) -> Vec<&Value> {
    let entries = rollup.and_then(Value::as_array);
    let mut out: Vec<&Value> = Vec::new();
    for entry in entries.into_iter().flatten() {
        let of = |entry: &Value| ["name", "workflowName", SOURCE].map(|key| text(entry, key));
        let known = !text(entry, SOURCE).is_empty();
        match out.iter_mut().find(|kept| known && of(kept) == of(entry)) {
            // One queued has no start yet, or the year 1: it is the newest.
            Some(kept) => {
                let started = |entry: &Value| {
                    let at = text(entry, "startedAt");

                    (at.is_empty() || at.starts_with("0001"), at)
                };
                if started(entry) >= started(kept) {
                    *kept = entry;
                }
            }
            None => out.push(entry),
        }
    }

    out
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
        assert_eq!(stands(&[queued, passed.clone()], same), says("pending", 1));
        assert_eq!(stands(&[nightly, passed], same), says("failing", 2));

        // A push's failure is not put right by the pull request's pass, nor one of who knows what.
        assert_eq!(
            stands(&runs, Some(&["pull_request", "push"])),
            says("failing", 2)
        );
        assert_eq!(stands(&runs, None), says("failing", 2));
    }
}
