//! How a repository's open pull requests are merged, as its settings and its merge queue say:
//! what `gh pr list` does not tell. One GraphQL query per full fetch that lists a pull request.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::github::MergeMethod;
use crate::hub::HubItem;
use crate::hub::blocked::RepoId;
use crate::lane::WorkKind;

/// The most of a merge queue's entries read: more than a queue builds at once.
const MAX_QUEUED: usize = 100;

/// Marks each pull request of `items` with whether it is in the default branch's merge queue, and
/// with the way it is merged where the repository allows no merge commit. `ask(host, query)` runs
/// a GraphQL query and gives the reply's `data`, or `None`. Unread, each keeps the way it had in
/// `prev`, and none counts as queued.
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
         nodes {{ pullRequest {{ number }} }} }} }} }} }}"
    );
    let reply = ask(host, &query);
    let repository = reply
        .as_ref()
        .map(|reply| &reply["data"]["repository"])
        .filter(|repository| repository.is_object());
    let queued = repository.map_or_else(HashSet::new, queued_in);
    for item in pulls {
        item.in_merge_queue = queued.contains(&item.number);
        item.merge_method = repository.map_or_else(
            || {
                let before = prev.get(&(item.kind, item.number));

                before.and_then(|before| before.merge_method)
            },
            method_of,
        );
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
        assert!(!unread[1].in_merge_queue);

        let rebased = marked(reply(false, false, Value::Null), &prev);
        assert_eq!(rebased[0].merge_method, Some(MergeMethod::Rebase));
        assert_eq!(
            marked(reply(true, true, Value::Null), &prev)[0].merge_method,
            None
        );
    }
}
