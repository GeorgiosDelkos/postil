use std::cell::RefCell;

use serde_json::json;

use super::*;
use crate::github::GhIssue;
use crate::hub::evaluate_issue;

fn web() -> RepoId {
    RepoId::of_url("https://github.com/GeorgiosDelkos/postil-playground-web/issues/6")
        .expect("an issue's URL names its repository")
}

fn said(body: &str) -> Vec<String> {
    body_references(body, &web(), 6)
        .iter()
        .map(|found| found.said_from(&web()))
        .collect()
}

fn issue(number: u64, body: &str, labels: &[&str]) -> HubItem {
    evaluate_issue(
        "/web",
        "postil-playground-web",
        GhIssue {
            number,
            title: format!("Issue {number}"),
            body: body.to_owned(),
            url: format!("https://github.com/GeorgiosDelkos/postil-playground-web/issues/{number}"),
            labels: labels.iter().map(|label| (*label).to_owned()).collect(),
            assignees: Vec::new(),
            author: "alice".to_owned(),
            created_at: "2026-12-01T00:00:00Z".to_owned(),
            updated_at: "2026-12-01T00:00:00Z".to_owned(),
        },
        Vec::new(),
        &[],
    )
}

/// The body of postil-playground-web#6, the real test data of #296.
const PLAYGROUND: &str = "Members want to see when each book is due back, with overdue loans \
     marked.\n\n**Blocked on GeorgiosDelkos/postil-playground-api#4**: the service does not \
     return a due date yet. Once `due_on` ships there:\n- `src/api.js` `memberLoans` passes \
     `due_on` through.";

#[test]
fn a_body_names_what_it_is_blocked_by_or_depends_on() {
    assert_eq!(said(PLAYGROUND), ["postil-playground-api#4"]);
    assert_eq!(said("Blocked by #3"), ["#3"]);
    assert_eq!(
        said("depends on: api#4, #5 and other/lib#9"),
        ["api#4", "#5", "other/lib#9"]
    );
    assert_eq!(
        said("DEPENDS ON https://github.com/GeorgiosDelkos/postil-playground-api/issues/4."),
        ["postil-playground-api#4"]
    );
    assert_eq!(
        said("blocked by https://github.com/o/r/pull/12#issuecomment-1 & #2"),
        ["o/r#12", "#2"]
    );

    // Named twice, and the issue itself, count once and not at all.
    assert_eq!(said("Blocked by #3. Depends on #3 and #6."), ["#3"]);
    assert_eq!(
        said("Blocked by GeorgiosDelkos/postil-playground-web#6"),
        Vec::<String>::new()
    );

    // Only after the words, and not in code.
    for none in [
        "See #3, api#4.",
        "This was unblocked by #3",
        "blocked byte #3",
        "Write `blocked by #3` to say so",
        "```\nblocked by #3\n```",
        "blocked by the service",
        "blocked by #0",
        "blocked by #3x",
    ] {
        assert_eq!(said(none), Vec::<String>::new(), "{none}");
    }

    // A list goes on past blanks and joiners, and ends at the first word that is none.
    assert_eq!(said("Blocked by #3, see #4"), ["#3"]);

    // Another host's issue is named with its owner.
    let ghe = body_references("blocked by https://ghe.corp/o/r/issues/2", &web(), 6);
    assert_eq!(ghe.len(), 1);
    assert_eq!(ghe[0].repo.host, "ghe.corp");
}

/// A fake `gh api graphql`: what it is asked is kept, and `answer` replies.
struct Fake<A> {
    asked: RefCell<Vec<String>>,
    answer: A,
}

impl<A: Fn(&str) -> Option<Value>> Fake<A> {
    fn new(answer: A) -> Self {
        Self {
            asked: RefCell::new(Vec::new()),
            answer,
        }
    }

    fn mark(&self, items: &mut [HubItem], prev: &[HubItem], cache: &Mutex<BlockerCache>, now: u64) {
        let prev = prev
            .iter()
            .map(|item| ((item.kind, item.number), item.clone()))
            .collect();
        mark_blocked(
            items,
            &prev,
            Asking {
                ask: |host: &str, query: &str| {
                    assert_eq!(host, "github.com");
                    self.asked.borrow_mut().push(query.to_owned());
                    (self.answer)(query)
                },
                cache,
                keep_secs: 600,
                now,
            },
        );
    }
}

fn refs(item: &HubItem) -> Vec<(BlockerSource, &str, bool)> {
    item.blocked_by
        .iter()
        .map(|b| (b.source, b.reference.as_str(), b.unknown))
        .collect()
}

/// A reply where api#4 is `api4`, #5 closed, and #6 is blocked natively by #7 (open) and #8
/// (closed); a repository it cannot read is missing, as GitHub leaves it out.
fn reply(api4: &str) -> impl Fn(&str) -> Option<Value> {
    let api4 = api4.to_owned();
    move |query: &str| {
        let mut data = serde_json::Map::new();
        if query.contains("blockedBy") {
            data.insert(
                "own".to_owned(),
                json!({ "issues": { "nodes": [
                    { "number": 6, "blockedBy": { "nodes": [
                        { "number": 7, "state": "OPEN",
                          "repository": { "nameWithOwner": "GeorgiosDelkos/postil-playground-web" } },
                        { "number": 8, "state": "CLOSED",
                          "repository": { "nameWithOwner": "GeorgiosDelkos/postil-playground-web" } },
                    ] } },
                    { "number": 1, "blockedBy": { "nodes": [] } },
                ] } }),
            );
        }

        for repo in ["postil-playground-api", "postil-playground-web", "secret"] {
            let asked = format!(": repository(owner: \"GeorgiosDelkos\", name: \"{repo}\")");
            for (at, _) in query.match_indices(&asked) {
                let alias = query[..at].rsplit(' ').next().unwrap_or_default();
                if alias == "own" {
                    continue;
                }

                let value = match repo {
                    "postil-playground-api" => json!({ "i4": { "state": api4 } }),
                    "postil-playground-web" => json!({ "i5": { "state": "CLOSED" } }),
                    _ => Value::Null,
                };
                data.insert(alias.to_owned(), value);
            }
        }

        Some(json!({ "data": data }))
    }
}

#[test]
fn an_issue_is_blocked_by_its_label_open_issues_it_names_and_its_dependencies() {
    let cache = Mutex::new(BlockerCache::default());
    let fake = Fake::new(reply("OPEN"));
    let mut items = vec![
        issue(6, PLAYGROUND, &[]),
        issue(1, "Depends on #5", &["Blocked"]),
        issue(2, "Blocked by secret#1", &[]),
        issue(3, "Nothing holds it", &[]),
        issue(9, "Blocked by #9", &[]),
    ];
    fake.mark(&mut items, &[], &cache, 1000);

    // One query for every issue, the named ones each once, by repository.
    assert_eq!(fake.asked.borrow().len(), 1);

    let query = fake.asked.borrow()[0].clone();
    assert!(query.contains("blockedBy(first: 10)"), "{query}");
    assert!(
        query.contains("i4: issueOrPullRequest(number: 4)"),
        "{query}"
    );
    assert_eq!(
        refs(&items[0]),
        [
            (BlockerSource::Reference, "postil-playground-api#4", false),
            (BlockerSource::Dependency, "#7", false),
        ]
    );
    assert_eq!(
        items[0].blocked_by[0].url.as_deref(),
        Some("https://github.com/GeorgiosDelkos/postil-playground-api/issues/4")
    );

    // Its label, whatever its case; #5 is closed.
    assert_eq!(refs(&items[1]), [(BlockerSource::Label, "Blocked", false)]);

    // A repository Postil cannot read: blocked, unknown.
    assert_eq!(
        refs(&items[2]),
        [(BlockerSource::Reference, "secret#1", true)]
    );
    assert!(items[2].is_blocked());
    assert!(!items[3].is_blocked());
    assert!(!items[4].is_blocked(), "a self-reference does not count");
}

#[test]
fn what_a_query_found_is_kept_for_the_sync_interval() {
    let cache = Mutex::new(BlockerCache::default());
    let open = Fake::new(reply("OPEN"));
    let mut items = vec![issue(6, PLAYGROUND, &[])];
    open.mark(&mut items, &[], &cache, 1000);

    // Within the interval api#4 is not asked of again, by this repository or another; the
    // repository's own dependencies are, with its next full fetch.
    let closed = Fake::new(reply("CLOSED"));
    let mut again = vec![issue(6, PLAYGROUND, &[])];
    closed.mark(&mut again, &items, &cache, 1599);
    let asked = closed.asked.borrow().clone();
    assert_eq!(asked.len(), 1);
    assert!(!asked[0].contains("issueOrPullRequest"), "{}", asked[0]);
    assert!(
        again[0]
            .blocked_by
            .iter()
            .any(|b| b.reference == "postil-playground-api#4")
    );

    // Past it, api#4 is asked of again, and found closed.
    let mut later = vec![issue(6, PLAYGROUND, &[])];
    closed.mark(&mut later, &again, &cache, 1600);
    assert!(closed.asked.borrow()[1].contains("i4: issueOrPullRequest"));
    assert_eq!(refs(&later[0]), [(BlockerSource::Dependency, "#7", false)]);
}

#[test]
fn a_failed_query_keeps_what_was_known_and_never_reads_as_ready() {
    let cache = Mutex::new(BlockerCache::default());
    let ok = Fake::new(reply("OPEN"));
    let mut before = vec![issue(6, PLAYGROUND, &[])];
    ok.mark(&mut before, &[], &cache, 1000);

    let offline = Fake::new(|_: &str| None);
    let mut now = vec![issue(6, &format!("{PLAYGROUND}\nDepends on #11"), &[])];
    offline.mark(&mut now, &before, &cache, 5000);
    assert_eq!(
        refs(&now[0]),
        [
            (BlockerSource::Reference, "postil-playground-api#4", false),
            (BlockerSource::Reference, "#11", true),
            (BlockerSource::Dependency, "#7", false),
        ]
    );

    // Nothing named, and no issue: nothing is asked.
    let quiet = Fake::new(|_: &str| None);
    let mut none: Vec<HubItem> = Vec::new();
    quiet.mark(&mut none, &[], &cache, 5000);
    assert!(quiet.asked.borrow().is_empty());
}

#[test]
fn a_host_without_issue_dependencies_is_asked_without_them_from_then_on() {
    let cache = Mutex::new(BlockerCache::default());
    let old_server = Fake::new(|query: &str| {
        if query.contains("blockedBy") {
            return Some(json!({ "errors": [
                { "message": "Field 'blockedBy' doesn't exist on type 'Issue'" }
            ] }));
        }
        reply("OPEN")(query)
    });

    let mut items = vec![issue(6, PLAYGROUND, &[])];
    old_server.mark(&mut items, &[], &cache, 1000);
    assert_eq!(old_server.asked.borrow().len(), 2);
    assert_eq!(
        refs(&items[0]),
        [(BlockerSource::Reference, "postil-playground-api#4", false)]
    );

    // Later fetches ask for what bodies name alone, and nothing when that is known.
    let mut again = vec![issue(6, PLAYGROUND, &[])];
    old_server.mark(&mut again, &items, &cache, 1100);
    assert_eq!(old_server.asked.borrow().len(), 2);
    assert!(again[0].is_blocked());
}

#[test]
fn an_issue_of_another_host_is_unknown_and_not_asked_of() {
    let cache = Mutex::new(BlockerCache::default());
    let fake = Fake::new(reply("OPEN"));
    let mut items = vec![issue(3, "Blocked by https://ghe.corp/o/r/issues/2", &[])];
    fake.mark(&mut items, &[], &cache, 1000);
    assert!(!fake.asked.borrow()[0].contains("issueOrPullRequest"));
    assert_eq!(refs(&items[0]), [(BlockerSource::Reference, "o/r#2", true)]);
}

#[test]
fn the_event_of_an_issue_ready_again_says_what_closed() {
    let mut blocked = issue(6, PLAYGROUND, &[]);
    blocked.blocked_by = vec![IssueBlocker {
        source: BlockerSource::Reference,
        reference: "postil-playground-api#4".to_owned(),
        url: None,
        unknown: false,
    }];
    assert_eq!(
        ready_summary(&blocked),
        "Ready: postil-playground-api#4 closed"
    );

    let ready = issue(6, PLAYGROUND, &[]);
    let mut seq = 0;
    let events = crate::hub::events::tests::diff_items(
        std::slice::from_ref(&blocked),
        std::slice::from_ref(&ready),
        100,
        &mut seq,
    );
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event_kind, crate::hub::HubEventKind::IssueUpdated);
    assert_eq!(events[0].summary, "Ready: postil-playground-api#4 closed");

    // Still blocked, or blocked anew: no news.
    let still = crate::hub::events::tests::diff_items(
        std::slice::from_ref(&blocked),
        std::slice::from_ref(&blocked),
        100,
        &mut seq,
    );
    assert_eq!(still, []);

    let anew = crate::hub::events::tests::diff_items(
        std::slice::from_ref(&ready),
        std::slice::from_ref(&blocked),
        100,
        &mut seq,
    );
    assert_eq!(anew, []);

    // A label taken off says so; its edit raises one event, not two.
    let mut labelled = issue(1, "", &["blocked"]);
    labelled.blocked_by = vec![IssueBlocker {
        source: BlockerSource::Label,
        reference: "blocked".to_owned(),
        url: None,
        unknown: false,
    }];

    let mut unlabelled = issue(1, "", &[]);
    unlabelled.revision = "later".to_owned();
    let events = crate::hub::events::tests::diff_items(&[labelled], &[unlabelled], 100, &mut seq);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].summary, "Ready: no longer labelled blocked");
}

#[test]
fn what_html_comments_hold_says_nothing() {
    // An issue template's hint is no reference.
    assert_eq!(
        said("<!-- If it waits for another issue, write: Blocked by #123 -->"),
        Vec::<String>::new()
    );
    assert_eq!(
        said("<!--\nDepends on #12\n-->\nBlocked by #4 <!-- and #5 --> and #7"),
        ["#4", "#7"]
    );

    // An unclosed comment hides the rest; code keeps one from opening.
    assert_eq!(said("Blocked by #4 <!-- depends on #5"), ["#4"]);
    assert_eq!(said("```\n<!--\n```\nBlocked by #4"), ["#4"]);
}

#[test]
fn a_body_naming_too_many_issues_is_held_and_asks_no_more() {
    let many: Vec<String> = (100..400).map(|n| format!("#{n}")).collect();
    let body = format!("Blocked by {}", many.join(", "));
    assert_eq!(said(&body).len(), MAX_NAMED + 1, "the rest is not read");

    let cache = Mutex::new(BlockerCache::default());
    let fake = Fake::new(reply("OPEN"));
    let mut items = vec![issue(1, &body, &[])];
    fake.mark(&mut items, &[], &cache, 1000);
    let query = fake.asked.borrow()[0].clone();
    assert_eq!(query.matches("issueOrPullRequest").count(), MAX_NAMED);

    let blockers = refs(&items[0]);
    assert_eq!(blockers.len(), MAX_NAMED + 1, "{blockers:?}");
    assert_eq!(
        blockers[MAX_NAMED],
        (BlockerSource::Reference, PAST_NAMED, true)
    );
}

#[test]
fn a_query_asks_of_at_most_its_share_and_the_next_one_the_rest() {
    // Twenty issues name twenty each: 400 named, asked of over two fetches.
    let items = || -> Vec<HubItem> {
        (1..=20)
            .map(|number| {
                let named: Vec<String> = (0..20)
                    .map(|at| format!("#{}", 1000 + number * 100 + at))
                    .collect();
                issue(number, &format!("Depends on {}", named.join(" ")), &[])
            })
            .collect()
    };

    let cache = Mutex::new(BlockerCache::default());
    let fake = Fake::new(reply("OPEN"));
    let mut first = items();
    fake.mark(&mut first, &[], &cache, 1000);

    let mut second = items();
    fake.mark(&mut second, &first, &cache, 1001);
    let asked = fake.asked.borrow().clone();
    let count = |query: &str| query.matches("issueOrPullRequest").count();
    assert_eq!((count(&asked[0]), count(&asked[1])), (MAX_ASKED, MAX_ASKED));

    let numbers = |query: &str| -> HashSet<String> {
        query
            .match_indices("(number: ")
            .map(|(at, _)| query[at..].split(')').next().unwrap_or_default().to_owned())
            .collect()
    };
    assert!(
        numbers(&asked[0]).is_disjoint(&numbers(&asked[1])),
        "the second asks of those the first did not"
    );
}

#[test]
fn a_new_issue_whose_dependencies_were_not_read_is_held() {
    let cache = Mutex::new(BlockerCache::default());
    let offline = Fake::new(|_: &str| None);
    let mut items = vec![issue(3, "Nothing named", &[])];
    offline.mark(&mut items, &[], &cache, 1000);
    assert_eq!(
        refs(&items[0]),
        [(BlockerSource::Dependency, UNREAD_DEPENDENCIES, true)]
    );

    // One seen before keeps what was known of it.
    let mut known = vec![issue(3, "Nothing named", &[])];
    offline.mark(&mut known, &[issue(3, "Nothing named", &[])], &cache, 1000);
    assert!(!known[0].is_blocked());

    // Read, nothing blocks it, and its event says so.
    let ok = Fake::new(reply("OPEN"));
    let mut read = vec![issue(3, "Nothing named", &[])];
    ok.mark(&mut read, &items, &cache, 1000);
    assert!(!read[0].is_blocked());
    assert_eq!(ready_summary(&items[0]), "Ready: nothing blocks it");

    // A host without issue dependencies asks none, and holds nothing for them.
    let old_server = Fake::new(|query: &str| {
        query.contains("blockedBy").then(|| {
            json!({ "errors": [{ "message": "Field 'blockedBy' doesn't exist on type 'Issue'" }] })
        })
    });

    let mut plain = vec![issue(3, "Nothing named", &[])];
    old_server.mark(&mut plain, &[], &Mutex::new(BlockerCache::default()), 1000);
    assert!(!plain[0].is_blocked());

    // Nor does one held while it was not yet known to have none: what held it goes.
    let mut later = vec![issue(3, "Nothing named", &[])];
    old_server.mark(
        &mut later,
        &items,
        &Mutex::new(BlockerCache::default()),
        1000,
    );
    assert!(!later[0].is_blocked());
}
