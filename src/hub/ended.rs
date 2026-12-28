//! Whether each pull request gone from GitHub's list of open ones was merged or closed, which the
//! list does not tell. One GraphQL query for them all, and none while no pull request went.
//! One that is open after all, which the list left out for a moment, stays. The same query asks for
//! the last words on them, which no later fetch would tell, and on those closed or merged here.

use std::cmp::Reverse;
use std::collections::HashMap;

use serde_json::Value;

use crate::hub::HubItem;
use crate::hub::blocked::RepoId;
use crate::hub::cache::SyncFetch;
use crate::hub::events::{HubEvent, HubEventKind, ListCut, make_event};
use crate::hub::talk;
use crate::lane::WorkKind;
use crate::thread::PullState;

/// The most pull requests asked about at once, the newest. Arbitrary: far more than end between
/// two syncs of a busy repository.
const MAX_ENDED: usize = 100;

/// How the pull requests gone from GitHub's list ended.
#[derive(Default)]
pub(super) struct Ends {
    /// By number.
    states: HashMap<u64, PullState>,
    /// Those with comments the engineer was not told of, and what the feed says of them: `None`
    /// where they were not read, for the next fetch to ask for.
    said: Vec<(HubItem, Option<String>)>,
}

/// How each pull request of `prev`, a repository's items before, that `items` no longer lists
/// ended; one GitHub calls open is put back in `items` as it was. `cut` is where the lists `items`
/// are of were cut. `ask(host, query)` runs a GraphQL query and gives GitHub's reply, or `None`.
/// One GitHub did not tell of is not in it. Those `closed_here` left the items before: only the
/// last words on them are asked for.
pub(super) fn settle_gone(
    (prev, closed_here): (&HashMap<(WorkKind, u64), HubItem>, &[HubItem]),
    items: &mut Vec<HubItem>,
    cut: &ListCut,
    ask: impl Fn(&str, &str) -> Option<Value>,
) -> Ends {
    let is_here = |old: &HubItem| closed_here.iter().any(|item| item.number == old.number);
    let mut gone: Vec<&HubItem> = prev
        .values()
        .filter(|old| old.kind == WorkKind::PullRequest && !is_here(old))
        .filter(|old| !items.iter().any(|item| item.is(old.kind, old.number)))
        .filter(|old| !cut.may_hide(old))
        .chain(closed_here)
        .collect();
    // The words are asked of the first ones alone: those owed since the fetch before.
    gone.sort_unstable_by_key(|old| (!is_here(old), Reverse(old.number)));
    gone.truncate(MAX_ENDED);

    let Some(own) = gone.first().and_then(|old| RepoId::of_url(&old.url)) else {
        return Ends::default();
    };

    let (host, owner, name) = own.parts();
    let query = |words: &dyn Fn(usize) -> String| {
        let pulls: Vec<String> = gone
            .iter()
            .enumerate()
            .map(|(at, HubItem { number, .. })| {
                let words = words(at);

                format!("p{number}: pullRequest(number: {number}) {{ state {words} }}")
            })
            .collect();

        format!(
            "query {{ repository(owner: \"{owner}\", name: \"{name}\") {{ {} }} }}",
            pulls.join(" ")
        )
    };
    // How they ended is known even where the words are too much to ask for.
    let reply = ask(host, &query(&talk::asked_last_words))
        .or_else(|| ask(host, &query(&|_| String::new())));
    let Some(reply) = reply else {
        return Ends::default();
    };

    let repository = &reply["data"]["repository"];
    let mut ends = Ends::default();
    for old in gone {
        let pull = &repository[format!("p{}", old.number)];
        let state = match pull["state"].as_str() {
            Some("MERGED") => PullState::Merged,
            Some("CLOSED") => PullState::Closed,
            Some("OPEN") if !is_here(old) => {
                items.push(old.clone());
                continue;
            }
            _ => continue,
        };
        ends.states.insert(old.number, state);
        if old.talk.is_some() && !talk::is_whole(pull) {
            ends.said.push((old.clone(), None));
        }
        if let Some(says) = talk::last_words(old, pull) {
            ends.said.push((old.clone(), Some(says)));
        }
    }

    ends
}

/// As [`settle_gone`], for `adopted`, another window's fetch taken from the cache, which does not
/// say how one ended.
pub(super) fn settle_adopted(
    before: (&HashMap<(WorkKind, u64), HubItem>, &[HubItem]),
    adopted: &mut SyncFetch,
    ask: impl Fn(&str, &str) -> Option<Value>,
) {
    if let SyncFetch::Updated {
        items, cut, ended, ..
    } = adopted
    {
        *ended = settle_gone(before, items, cut, ask);
    }
}

impl Ends {
    /// Whether GitHub told that pull request `number` ended, and the last words on it.
    pub(super) fn tells_of(&self, number: u64) -> bool {
        self.states.contains_key(&number) && !self.unread().any(|old| old.number == number)
    }

    fn unread(&self) -> impl Iterator<Item = &HubItem> {
        self.said
            .iter()
            .filter(|(_, says)| says.is_none())
            .map(|(item, _)| item)
    }

    /// Those whose last words the next fetch is to ask for, but for those `asked_before`, which
    /// wait for it already.
    pub(super) fn owed(&self, asked_before: &[HubItem]) -> Vec<HubItem> {
        let is_new = |old: &&HubItem| asked_before.iter().all(|item| item.number != old.number);

        self.unread().filter(is_new).cloned().collect()
    }

    /// Says in each event of `events` that tells of a pull request gone how it ended, and adds
    /// those of the last words on them, at `now`.
    pub(super) fn say(self, events: &mut Vec<HubEvent>, now: u64, seq: &mut u64) {
        for event in events.iter_mut() {
            if event.event_kind != HubEventKind::PrClosedOrMerged {
                continue;
            }

            let said = match self.states.get(&event.number) {
                Some(PullState::Merged) => "PR merged",
                Some(PullState::Closed) => "PR closed without merging",
                Some(PullState::Open) | None => continue,
            };
            said.clone_into(&mut event.summary);
        }

        for (item, says) in self.said {
            let Some(says) = says else { continue };

            let mut event = make_event(&item, HubEventKind::PrCommented, now, seq);
            event.summary = says;
            events.push(event);
        }
    }
}
