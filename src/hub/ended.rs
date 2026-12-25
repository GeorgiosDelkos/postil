//! Whether each pull request gone from GitHub's list of open ones was merged or closed, which the
//! list does not tell. One GraphQL query for them all, and none while no pull request went.

use std::cmp::Reverse;
use std::collections::HashMap;

use serde_json::Value;

use crate::hub::HubItem;
use crate::hub::blocked::RepoId;
use crate::hub::events::{HubEvent, HubEventKind, may_be_past_the_end};
use crate::lane::WorkKind;
use crate::thread::PullState;

/// The most pull requests asked about at once, the newest. Arbitrary: far more than end between
/// two syncs of a busy repository.
const MAX_ENDED: usize = 100;

/// How each pull request of `prev`, a repository's items before, that `items` no longer lists
/// ended, by its number. `ask(host, query)` runs a GraphQL query and gives GitHub's reply, or
/// `None`. One GitHub did not tell of, or calls open, is not in it.
pub(super) fn read_ends(
    prev: &HashMap<(WorkKind, u64), HubItem>,
    items: &[HubItem],
    ask: impl FnOnce(&str, &str) -> Option<Value>,
) -> HashMap<u64, PullState> {
    let mut gone: Vec<&HubItem> = prev
        .values()
        .filter(|old| old.kind == WorkKind::PullRequest)
        .filter(|old| !items.iter().any(|item| item.is(old.kind, old.number)))
        .filter(|old| !may_be_past_the_end(items, old))
        .collect();
    gone.sort_unstable_by_key(|old| Reverse(old.number));
    gone.truncate(MAX_ENDED);

    let Some(own) = gone.first().and_then(|old| RepoId::of_url(&old.url)) else {
        return HashMap::new();
    };

    let (host, owner, name) = own.parts();
    let pulls: Vec<String> = gone
        .iter()
        .map(|old| format!("p{0}: pullRequest(number: {0}) {{ state }}", old.number))
        .collect();
    let query = format!(
        "query {{ repository(owner: \"{owner}\", name: \"{name}\") {{ {} }} }}",
        pulls.join(" ")
    );
    let Some(reply) = ask(host, &query) else {
        return HashMap::new();
    };

    let repository = &reply["data"]["repository"];
    let end_of = |old: &HubItem| match repository[format!("p{}", old.number)]["state"].as_str()? {
        "MERGED" => Some((old.number, PullState::Merged)),
        "CLOSED" => Some((old.number, PullState::Closed)),
        _ => None,
    };

    gone.into_iter().filter_map(end_of).collect()
}

/// Says in each event of `events` that tells of a pull request gone how it ended, for those in
/// `ends` ([`read_ends`]).
pub(super) fn say_ends(events: &mut [HubEvent], ends: &HashMap<u64, PullState>) {
    for event in events {
        if event.event_kind != HubEventKind::PrClosedOrMerged {
            continue;
        }

        let said = match ends.get(&event.number) {
            Some(PullState::Merged) => "PR merged",
            Some(PullState::Closed) => "PR closed without merging",
            Some(PullState::Open) | None => continue,
        };
        said.clone_into(&mut event.summary);
    }
}
