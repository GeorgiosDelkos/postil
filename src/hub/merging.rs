//! How a repository's open pull requests are merged, as its settings and its merge queue say,
//! what their reviews come to, and the issues merging each closes: what `gh pr list` does not
//! tell, or an older `gh` cannot. One GraphQL query per full fetch that lists a pull request.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::github::MergeMethod;
use crate::hub::HubItem;
use crate::hub::blocked::RepoId;
use crate::lane::WorkKind;

/// The most of a merge queue's entries read: more than a queue builds at once.
const MAX_QUEUED: usize = 100;
/// The most pull requests, the newest, whose linked issues are read: what one page holds.
const MAX_PULLS: usize = 100;
/// The most reviewers whose last word is read of one pull request.
const MAX_REVIEWERS: usize = 30;
/// The most linked issues read of one pull request: GitHub links no more by hand than 10.
const MAX_LINKS: usize = 20;

const APPROVED: &str = "APPROVED";
const ASKED: &str = "CHANGES_REQUESTED";

/// Marks each pull request of `items` with whether it is in the default branch's merge queue,
/// with the way it is merged where the repository allows no merge commit, with what its reviews
/// come to where GitHub gives no decision, and with the issues GitHub links it to.
/// `ask(host, query)` runs a GraphQL query and gives GitHub's reply, or `None`. Unread, each keeps
/// what it had in `prev`.
pub(super) fn mark_merging(
    items: &mut [HubItem],
    prev: &HashMap<(WorkKind, u64), HubItem>,
    ask: impl FnOnce(&str, &str) -> Option<Value>,
) {
    let mut pulls = items
        .iter_mut()
        .filter(|item| item.kind == WorkKind::PullRequest)
        .peekable();
    let Some(own) = pulls.peek().and_then(|item| RepoId::of_url(&item.url)) else {
        return;
    };

    let (host, owner, name) = own.parts();
    let query = format!(
        "query {{ repository(owner: \"{owner}\", name: \"{name}\") {{ mergeCommitAllowed \
         squashMergeAllowed rebaseMergeAllowed mergeQueue {{ entries(first: {MAX_QUEUED}) {{ \
         nodes {{ pullRequest {{ number }} }} }} }} pullRequests(states: OPEN, first: {MAX_PULLS}, \
         orderBy: {{ field: CREATED_AT, direction: DESC }}) {{ nodes {{ number \
         latestOpinionatedReviews(first: {MAX_REVIEWERS}, writersOnly: true) {{ nodes {{ state \
         commit {{ oid }} }} }} closingIssuesReferences(first: {MAX_LINKS}) {{ nodes {{ number repository {{ \
         nameWithOwner }} }} }} }} }} }} }}"
    );
    let reply = ask(host, &query);
    let repository = reply
        .as_ref()
        .map(|reply| &reply["data"]["repository"])
        .filter(|repository| repository.is_object());
    let queued = repository.map(queued_in);
    let reviews = repository.map_or_else(HashMap::new, reviews_in);
    let mut links = repository.map_or_else(HashMap::new, |repository| {
        links_in(repository, &format!("{owner}/{name}"))
    });
    for item in pulls {
        let before = prev.get(&(item.kind, item.number));
        item.in_merge_queue = queued.as_ref().map_or_else(
            || before.is_some_and(|before| before.in_merge_queue),
            |queued| queued.contains(&item.number),
        );
        if item.review_decision.is_none() {
            item.review_decision = match reviews.get(&item.number) {
                Some(reviews) => decided_by(reviews, item.head_oid.as_deref()),
                None => before.and_then(|before| kept_decision(before, item)),
            };
        }
        item.merge_method =
            repository.map_or_else(|| before.and_then(|before| before.merge_method), method_of);
        item.github_links = links
            .remove(&item.number)
            .or_else(|| before.map(|before| before.github_links.clone()))
            .unwrap_or_default();
    }
}

/// The numbers of the pull requests in the merge queue of `repository`, none without one.
fn queued_in(repository: &Value) -> HashSet<u64> {
    let entries = repository["mergeQueue"]["entries"]["nodes"].as_array();

    entries
        .into_iter()
        .flatten()
        .filter_map(|entry| entry["pullRequest"]["number"].as_u64())
        .collect()
}

/// The reviews of each pull request of `repository`, by its number: the last of each reviewer who
/// can write to it that approves or asks for changes, as its state and the commit it read. A
/// comment after it does not take it back.
fn reviews_in(repository: &Value) -> HashMap<u64, Vec<(&str, &str)>> {
    fn word(value: &Value) -> &str {
        value.as_str().unwrap_or_default()
    }

    let mut out = HashMap::new();
    for pull in repository["pullRequests"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let reviews = pull["latestOpinionatedReviews"]["nodes"].as_array();
        if let (Some(number), Some(reviews)) = (pull["number"].as_u64(), reviews) {
            let said = reviews
                .iter()
                .map(|review| (word(&review["state"]), word(&review["commit"]["oid"])));
            out.insert(number, said.collect());
        }
    }

    out
}

/// What `reviews` come to for a pull request at `head`: changes asked for, until their reviewer
/// says otherwise, else an approval of that very commit. Commits pushed since were approved by
/// nobody.
fn decided_by(reviews: &[(&str, &str)], head: Option<&str>) -> Option<String> {
    let asked = reviews.iter().any(|(state, _)| *state == ASKED);
    let approved = reviews
        .iter()
        .any(|(state, oid)| *state == APPROVED && Some(*oid) == head);

    if asked {
        Some(ASKED.to_owned())
    } else {
        approved.then(|| APPROVED.to_owned())
    }
}

/// What the decision `before` had still says of `item`, whose reviews could not be read.
fn kept_decision(before: &HubItem, item: &HubItem) -> Option<String> {
    let decision = before.review_decision.as_deref()?;
    let holds = decision == ASKED || (decision == APPROVED && before.head_oid == item.head_oid);

    holds.then(|| decision.to_owned())
}

/// The issues of `repository` itself, named `own`, that each of its pull requests is linked to,
/// by the pull request's number: one whose links GitHub did not give is not in it.
fn links_in(repository: &Value, own: &str) -> HashMap<u64, Vec<u64>> {
    let pulls = repository["pullRequests"]["nodes"].as_array();
    let links_of = |pull: &Value| {
        let links = pull["closingIssuesReferences"]["nodes"].as_array()?;
        let issues = links.iter().filter(|issue| {
            let of = issue["repository"]["nameWithOwner"].as_str();

            of.is_some_and(|of| of.eq_ignore_ascii_case(own))
        });
        let numbers = issues.filter_map(|issue| issue["number"].as_u64());

        Some((pull["number"].as_u64()?, numbers.collect()))
    };

    pulls.into_iter().flatten().filter_map(links_of).collect()
}

/// How `repository` merges when it allows no merge commit, Postil's own way: squashed, else
/// rebased. `None` when it allows one, or says nothing.
fn method_of(repository: &Value) -> Option<MergeMethod> {
    let allows = |key: &str| repository[key].as_bool();
    if allows("mergeCommitAllowed") != Some(false) {
        return None;
    }

    if allows("squashMergeAllowed") == Some(true) {
        Some(MergeMethod::Squash)
    } else {
        (allows("rebaseMergeAllowed") == Some(true)).then_some(MergeMethod::Rebase)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::hub::events::tests::make_pr;
    use crate::hub::links::pr_closing_issues;

    fn marked(reply: Option<Value>, prev: &HashMap<(WorkKind, u64), HubItem>) -> Vec<HubItem> {
        let mut items = vec![make_pr(7, "a"), make_pr(8, "b")];
        for item in &mut items {
            item.url = format!("https://github.com/owner/repo/pull/{}", item.number);
        }
        mark_merging(&mut items, prev, |host, query| {
            assert_eq!(host, "github.com");
            assert!(
                query.contains("owner: \"owner\", name: \"repo\""),
                "{query}"
            );

            reply
        });

        items
    }

    #[test]
    fn the_queue_and_the_way_to_merge_are_read_and_the_way_kept_when_they_are_not() {
        let reply = |merge: bool, squash: bool, queue: Value| {
            Some(json!({ "data": { "repository": {
                "mergeCommitAllowed": merge,
                "squashMergeAllowed": squash,
                "rebaseMergeAllowed": true,
                "mergeQueue": queue,
            } } }))
        };
        let queue = json!({ "entries": { "nodes": [{ "pullRequest": { "number": 8 } }] } });

        let items = marked(reply(false, true, queue), &HashMap::new());
        assert_eq!([false, true], [0, 1].map(|at| items[at].in_merge_queue));
        assert_eq!(items[0].merge_method, Some(MergeMethod::Squash));

        let prev = items
            .into_iter()
            .map(|item| ((item.kind, item.number), item));
        let prev = prev.collect();
        let unread = marked(None, &prev);
        assert_eq!(unread[0].merge_method, Some(MergeMethod::Squash));
        assert!(
            unread[1].in_merge_queue,
            "no answer says nothing of the queue"
        );

        let rebased = marked(reply(false, false, Value::Null), &prev);
        assert_eq!(rebased[0].merge_method, Some(MergeMethod::Rebase));
        assert_eq!(
            marked(reply(true, true, Value::Null), &prev)[0].merge_method,
            None
        );
    }

    /// An issue linked by hand in the sidebar is in no word of the pull request; one of another
    /// repository has the number of another issue here.
    #[test]
    fn the_issues_github_links_are_closed_with_the_pull_request_and_kept_when_unread() {
        let links = |nodes: Value| {
            Some(
                json!({ "data": { "repository": { "pullRequests": { "nodes": [
                { "number": 7, "closingIssuesReferences": { "nodes": nodes } },
            ] } } } }),
            )
        };
        let of = |number: u64, repo: &str| json!({ "number": number, "repository": { "nameWithOwner": repo } });

        let items = marked(
            links(json!([of(3, "Owner/Repo"), of(4, "owner/other")])),
            &HashMap::new(),
        );
        assert_eq!(pr_closing_issues(&items[0]), [3]);

        let prev = items
            .into_iter()
            .map(|item| ((item.kind, item.number), item))
            .collect();
        assert_eq!(pr_closing_issues(&marked(None, &prev)[0]), [3]);
        assert_eq!(
            pr_closing_issues(&marked(links(json!([])), &prev)[0]),
            Vec::<u64>::new()
        );
    }

    /// Where no review is required GitHub decides nothing: its reviewers do.
    #[test]
    fn reviews_decide_where_github_does_not_and_an_approval_is_of_its_commit() {
        let after = |reviews: &[(&str, &str)], prev: &HashMap<(WorkKind, u64), HubItem>| {
            let nodes: Vec<Value> = reviews
                .iter()
                .map(|(state, oid)| json!({ "state": state, "commit": { "oid": oid } }))
                .collect();
            let pull = json!({ "number": 7, "latestOpinionatedReviews": { "nodes": nodes } });
            let reply =
                json!({ "data": { "repository": { "pullRequests": { "nodes": [pull] } } } });

            marked(Some(reply), prev).swap_remove(0)
        };
        let decided =
            |reviews: &[(&str, &str)]| after(reviews, &HashMap::new()).review_decision.clone();

        // Pull request 7 is at "a".
        assert_eq!(decided(&[(APPROVED, "a")]).as_deref(), Some(APPROVED));
        assert_eq!(decided(&[(APPROVED, "older")]), None);
        assert_eq!(
            decided(&[(APPROVED, "a"), (ASKED, "older")]).as_deref(),
            Some(ASKED)
        );

        // Not read, an approval holds for its commit only, and a request for changes stands.
        let unread = |reviews: &[(&str, &str)], head: &str| {
            let mut before = after(reviews, &HashMap::new());
            before.head_oid = Some(head.to_owned());
            let prev = HashMap::from([((before.kind, before.number), before)]);

            marked(None, &prev).swap_remove(0).review_decision
        };
        assert_eq!(unread(&[(APPROVED, "a")], "a").as_deref(), Some(APPROVED));
        assert_eq!(unread(&[(APPROVED, "a")], "older"), None);
        assert_eq!(unread(&[(ASKED, "a")], "older").as_deref(), Some(ASKED));
    }
}
