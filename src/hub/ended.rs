//! Whether each pull request gone from GitHub's list of open ones was merged or closed, which the
//! list does not tell. One GraphQL query for them all, and none while no pull request went.
//! One that is open after all, which the list left out for a moment, stays.

use std::cmp::Reverse;
use std::collections::HashMap;

use serde_json::Value;

use crate::hub::HubItem;
use crate::hub::blocked::RepoId;
use crate::hub::cache::SyncFetch;
use crate::hub::events::{HubEvent, HubEventKind, ListCut};
use crate::lane::WorkKind;
use crate::thread::PullState;

/// The most pull requests asked about at once, the newest. Arbitrary: far more than end between
/// two syncs of a busy repository.
const MAX_ENDED: usize = 100;

/// How each pull request of `prev`, a repository's items before, that `items` no longer lists
/// ended, by its number; one GitHub calls open is put back in `items` as it was. `cut` is where
/// the lists `items` are of were cut. `ask(host, query)` runs a GraphQL query and gives GitHub's
/// reply, or `None`. One GitHub did not tell of is in neither.
pub(super) fn settle_gone(
    prev: &HashMap<(WorkKind, u64), HubItem>,
    items: &mut Vec<HubItem>,
    cut: &ListCut,
    ask: impl FnOnce(&str, &str) -> Option<Value>,
) -> HashMap<u64, PullState> {
    let mut gone: Vec<&HubItem> = prev
        .values()
        .filter(|old| old.kind == WorkKind::PullRequest)
        .filter(|old| !items.iter().any(|item| item.is(old.kind, old.number)))
        .filter(|old| !cut.may_hide(old))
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
    let mut ends = HashMap::new();
    for old in gone {
        match repository[format!("p{}", old.number)]["state"].as_str() {
            Some("MERGED") => drop(ends.insert(old.number, PullState::Merged)),
            Some("CLOSED") => drop(ends.insert(old.number, PullState::Closed)),
            Some("OPEN") => items.push(old.clone()),
            _ => {}
        }
    }

    ends
}

/// As [`settle_gone`], for `adopted`, another window's fetch taken from the cache, which does not
/// say how one ended.
pub(super) fn settle_adopted(
    prev: &HashMap<(WorkKind, u64), HubItem>,
    adopted: &mut SyncFetch,
    ask: impl FnOnce(&str, &str) -> Option<Value>,
) {
    if let SyncFetch::Updated {
        items, cut, ended, ..
    } = adopted
    {
        *ended = settle_gone(prev, items, cut, ask);
    }
}

/// Says in each event of `events` that tells of a pull request gone how it ended, for those in
/// `ends` ([`settle_gone`]).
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
