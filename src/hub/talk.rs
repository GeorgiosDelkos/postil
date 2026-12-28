//! What others wrote on the engineer's own pull requests, and in the conversations they take part
//! in, since the Hub last looked: one GraphQL query per full fetch, for those that changed.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::autopilot::shortened;
use crate::hub::HubItem;
use crate::hub::blocked::RepoId;
use crate::lane::WorkKind;
use crate::usage::parse_rfc3339_secs;

/// The most pull requests asked about in one query, the engineer's own first, then the longest
/// waiting: the others are asked about at the next fetch.
const MAX_ASKED: usize = 10;
/// The most conversations on lines read of one pull request, the newest, and the most comments,
/// the newest, of each and of the pull request itself.
const MAX_THREADS: usize = 100;
const MAX_COMMENTS: usize = 30;
/// The most reviews read of one pull request, the newest: each single comment on a line makes one
/// without words.
const MAX_REVIEWS: usize = 100;
/// The most characters an entry says of a comment, and the most of its authors it names.
const MAX_WORDS: usize = 80;
const MAX_NAMED: usize = 2;

/// What was read of the comments on a pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PullTalk {
    /// The time, as GitHub writes it, up to which they were read.
    read_to: String,
    /// What the last read that found something new found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) news: Option<TalkNews>,
    /// The last review by someone else that GitHub's decision on it was read with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    verdict: Option<Verdict>,
}

/// A review that approved or asked for changes, as GitHub's decision says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Verdict {
    /// When it was given.
    at: String,
    /// GitHub's word for it, that of [`HubItem::review_decision`].
    state: String,
    /// What the feed says of it: who gave it, and why.
    pub(crate) says: String,
    /// What else is new, from others or since: for another window that takes both up at once, what
    /// was new before it too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    others: Option<TalkNews>,
}

/// Comments written since the read before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TalkNews {
    /// When the newest was written.
    at: String,
    /// What the feed says of them.
    pub(crate) says: String,
}

/// One comment by someone else, not a bot.
#[derive(Clone, Copy)]
struct Comment<'a> {
    /// Their login, unless their account is gone.
    author: Option<&'a str>,
    at: &'a str,
    body: &'a str,
    /// Whether it is in a conversation the engineer wrote in before.
    is_reply: bool,
}

/// Marks each pull request of `items` that changed since its comments were last read, as `prev`
/// has it, with what others wrote since. `known_at` is when GitHub was read for `prev`, or `None`
/// when what changed since is no news: then all of it counts as read. Nor is what was said on a
/// pull request before it was first seen, unless it was opened since. The engineer opened those
/// in `own`. `ask(host, query)` runs a GraphQL query and gives GitHub's reply, or `None`: unread,
/// a pull request is asked about again.
pub(super) fn mark_talk(
    items: &mut [HubItem],
    prev: &HashMap<(WorkKind, u64), HubItem>,
    known_at: Option<u64>,
    own: &HashSet<u64>,
    ask: impl FnOnce(&str, &str) -> Option<Value>,
) {
    let mut changed = Vec::new();
    for item in items.iter_mut().filter(|i| i.kind == WorkKind::PullRequest) {
        let before = prev.get(&(item.kind, item.number));
        let mut talk = before
            .and_then(|before| before.talk.clone())
            .unwrap_or_else(|| {
                let is_new = before.map_or_else(
                    || parse_rfc3339_secs(&item.created_at) >= known_at,
                    |before| before.created_here,
                );

                PullTalk {
                    read_to: if is_new {
                        item.created_at.clone()
                    } else {
                        item.updated_at.clone()
                    },
                    news: None,
                    verdict: None,
                }
            });

        let is_changed = item.updated_at > talk.read_to;
        if is_changed && known_at.is_none() {
            talk.read_to.clone_from(&item.updated_at);
        }
        item.talk = Some(talk);
        if is_changed && known_at.is_some() {
            changed.push(item);
        }
    }
    let Some(repo) = changed.first().and_then(|item| RepoId::of_url(&item.url)) else {
        return;
    };

    changed.sort_by(|a, b| {
        let order = |item: &HubItem| (!own.contains(&item.number), item.updated_at.clone());

        order(a).cmp(&order(b))
    });
    changed.truncate(MAX_ASKED);
    let (host, owner, name) = repo.parts();
    let mut query = format!("query {{ repository(owner: \"{owner}\", name: \"{name}\") {{");
    for item in &changed {
        let number = item.number;
        query.push_str(&format!(
            " p{number}: pullRequest(number: {number}) {{ {} }}",
            asked_words()
        ));
    }
    query.push_str(" } }");
    let Some(reply) = ask(host, &query) else {
        return;
    };

    for item in changed {
        let pull = &reply["data"]["repository"][format!("p{}", item.number)];
        if let Some(talk) = item.talk.as_mut().filter(|_| is_whole(pull)) {
            talk.read(pull, &item.updated_at, item.review_decision.as_deref());
        }
    }
}

/// What a query asks of a pull request to know what was written on it ([`PullTalk::read`]).
fn asked_words() -> String {
    let said = "viewerDidAuthor isMinimized body author { __typename login }";

    format!(
        "viewerDidAuthor \
         comments(last: {MAX_COMMENTS}) {{ nodes {{ createdAt {said} }} }} \
         reviews(last: {MAX_REVIEWS}) {{ nodes {{ submittedAt state \
         authorCanPushToRepository {said} }} }} \
         reviewThreads(last: {MAX_THREADS}) {{ nodes {{ \
         comments(last: {MAX_COMMENTS}) {{ nodes {{ createdAt \
         pullRequestReview {{ submittedAt }} {said} }} }} }} }}"
    )
}

/// What a query asks of the `at`th of the pull requests that ended, to know the last words on it
/// too ([`last_words`]): as many as are asked about at once while they are open.
pub(super) fn asked_last_words(at: usize) -> String {
    if at < MAX_ASKED {
        asked_words()
    } else {
        String::new()
    }
}

/// What the feed says of the comments on `item`, which ended, since they were last read: it is in
/// no list any more, so no later fetch tells of them. `pull` is what GitHub gave of it.
pub(super) fn last_words(item: &HubItem, pull: &Value) -> Option<String> {
    let known = item.talk.as_ref().filter(|_| is_whole(pull))?;
    let mut talk = known.clone();
    talk.read(pull, &item.updated_at, None);

    talk.news_since(Some(known)).map(|news| news.says.clone())
}

/// Whether GitHub gave all that was asked of `pull`: in a reply with an error, a part is null.
pub(super) fn is_whole(pull: &Value) -> bool {
    ["comments", "reviews", "reviewThreads"]
        .iter()
        .all(|part| pull[part]["nodes"].is_array())
}

impl PullTalk {
    /// What the comments are read to once `self` lands where `held` was: the later of the two, as
    /// another window's fetch, or one that could not read them, may be behind.
    pub(super) fn or_later(self, held: Option<&Self>) -> Self {
        match held {
            Some(held) if held.read_to > self.read_to => held.clone(),
            _ => self,
        }
    }

    /// What is news in `self` to those who were told all that `held` was read to.
    pub(super) fn news_since(&self, held: Option<&Self>) -> Option<&TalkNews> {
        self.news
            .as_ref()
            .filter(|news| held.is_none_or(|held| news.at > held.read_to))
    }

    /// The review in `self` that made GitHub's decision `state`, for those who were told all that
    /// `held` was read to.
    pub(super) fn verdict_since(&self, held: Option<&Self>, state: &str) -> Option<&Verdict> {
        self.verdict
            .as_ref()
            .filter(|verdict| verdict.state == state)
            .filter(|verdict| held.is_none_or(|held| verdict.at > held.read_to))
    }

    /// Takes up what `pull`, as GitHub gave it, holds since the last read. `updated_at` is when it
    /// last changed, and `decision` what its reviews come to.
    fn read(&mut self, pull: &Value, updated_at: &str, decision: Option<&str>) {
        let mut new = comments_of(pull);
        new.retain(|comment| *comment.at > *self.read_to);
        new.sort_by_key(|comment| comment.at);

        let verdict = decision.and_then(|state| verdict_of(pull, &self.read_to, state, &new));
        if let Some(mut verdict) = verdict {
            verdict.others = verdict.others.or_else(|| self.news.clone());
            self.verdict = Some(verdict);
        } else if let Some(held) = self.verdict.as_mut().filter(|_| !new.is_empty()) {
            held.others = news_of(&new);
        }

        // One written while GitHub was read is newer than the change it was asked about for.
        let newest = new.last().map(|comment| comment.at.to_owned());
        self.news = news_of(&new).or_else(|| self.news.take());
        let given = self.verdict.as_ref().map(|verdict| verdict.at.clone());
        self.read_to = newest
            .into_iter()
            .chain(given)
            .chain([updated_at.to_owned()])
            .max()
            .unwrap_or_default();
    }
}

impl Verdict {
    /// What is news besides, to those who were told all that `held` was read to.
    pub(super) fn others_since(&self, held: Option<&PullTalk>) -> Option<&TalkNews> {
        self.others
            .as_ref()
            .filter(|news| held.is_none_or(|held| news.at > held.read_to))
    }
}

/// What others wrote on `pull` for the engineer to read: all of it when they opened it, else what
/// follows their own words in a conversation on its lines.
fn comments_of(pull: &Value) -> Vec<Comment<'_>> {
    let is_own = pull["viewerDidAuthor"].as_bool() == Some(true);
    let mut out = Vec::new();
    if is_own {
        out.extend(nodes(&pull["comments"]).filter_map(|each| comment(each, false)));
        out.extend(nodes(&pull["reviews"]).filter_map(|each| comment(each, false)));
    }
    for thread in nodes(&pull["reviewThreads"]) {
        let mut took_part = false;
        for each in nodes(&thread["comments"]) {
            if is_viewers(each) {
                took_part = true;
            } else if is_own || took_part {
                out.extend(comment(each, took_part));
            }
        }
    }

    out
}

/// The review given last on `pull` after `read_to` that `state`, GitHub's decision, is of, with
/// what is `new` told as its reviewer's or as the others'. One by the engineer is no news to
/// them, and one by who cannot write to the repository decides nothing.
fn verdict_of(pull: &Value, read_to: &str, state: &str, new: &[Comment<'_>]) -> Option<Verdict> {
    let is_decisive = |review: &&Value| {
        matches!(
            review["state"].as_str(),
            Some("APPROVED" | "CHANGES_REQUESTED")
        )
    };
    let is_taken_back = |review: &Value| {
        nodes(&pull["reviews"]).filter(is_decisive).any(|later| {
            later["author"] == review["author"]
                && later["submittedAt"].as_str() > review["submittedAt"].as_str()
        })
    };
    let (at, review) = nodes(&pull["reviews"])
        .filter(|review| review["state"] == state && !is_viewers(review))
        .filter(|review| !is_taken_back(review))
        .filter(|review| review["authorCanPushToRepository"].as_bool() == Some(true))
        .filter_map(|review| Some((review["submittedAt"].as_str()?, review)))
        .filter(|(at, _)| *at > read_to)
        .max_by_key(|(at, _)| *at)?;

    let author = review["author"]["login"].as_str();
    let did = if state == "APPROVED" {
        "approved"
    } else {
        "asked for changes"
    };
    let (theirs, others): (Vec<_>, Vec<_>) =
        new.iter().copied().partition(|each| each.author == author);
    let why = match theirs[..] {
        [] => String::new(),
        [only] => words_of(only.body).map_or_default(|words| format!(": \u{201c}{words}\u{201d}")),
        _ => format!(", with {} comments", theirs.len()),
    };

    Some(Verdict {
        at: at.to_owned(),
        state: state.to_owned(),
        says: format!("{} {did}{why}", name_of(author)),
        others: news_of(&others),
    })
}

/// How the feed names `author`: an account that is gone has none.
fn name_of(author: Option<&str>) -> String {
    author.map_or_else(|| "someone".to_owned(), |login| format!("@{login}"))
}

/// The nodes of the connection `of`.
fn nodes(of: &Value) -> impl Iterator<Item = &Value> {
    of["nodes"].as_array().into_iter().flatten()
}

/// Whether the engineer wrote `said`.
fn is_viewers(said: &Value) -> bool {
    said["viewerDidAuthor"].as_bool() == Some(true)
}

/// `said`, a comment or a review, unless the engineer or a bot wrote it, it was hidden on GitHub,
/// or it has no words.
fn comment(said: &Value, is_reply: bool) -> Option<Comment<'_>> {
    let author = &said["author"];
    let body = said["body"].as_str().unwrap_or_default();
    let is_left_out = is_viewers(said)
        || said["isMinimized"].as_bool() == Some(true)
        || author["__typename"] == "Bot"
        || body.trim().is_empty();
    if is_left_out {
        return None;
    }

    // One of a review is seen by others once the review is sent, however long before it was
    // written.
    let at = [
        &said["submittedAt"],
        &said["pullRequestReview"]["submittedAt"],
        &said["createdAt"],
    ]
    .into_iter()
    .find_map(Value::as_str)?;

    Some(Comment {
        author: author["login"].as_str(),
        at,
        body,
        is_reply,
    })
}

/// `new`, the oldest first, as news, if there is any.
fn news_of(new: &[Comment<'_>]) -> Option<TalkNews> {
    let last = new.last()?;

    Some(TalkNews {
        at: last.at.to_owned(),
        says: says_of(new),
    })
}

/// What the feed says of `new`, the oldest first: the words of a single one, else how many there
/// are and from whom.
fn says_of(new: &[Comment<'_>]) -> String {
    if let [only] = new {
        let who = name_of(only.author);
        let did = if only.is_reply {
            "replied to you"
        } else {
            "commented"
        };

        return match words_of(only.body) {
            Some(words) => format!("{who} {did}: \u{201c}{words}\u{201d}"),
            None => format!("{who} {did}"),
        };
    }

    let mut authors: Vec<String> = Vec::new();
    for author in new.iter().map(|comment| name_of(comment.author)) {
        if !authors.contains(&author) {
            authors.push(author);
        }
    }
    let others = authors.len().saturating_sub(MAX_NAMED);
    let named = authors[..authors.len() - others].join(if others == 0 { " and " } else { ", " });
    let rest = match others {
        0 => String::new(),
        1 => " and 1 other".to_owned(),
        _ => format!(" and {others} others"),
    };

    format!("{} new comments, from {named}{rest}", new.len())
}

/// The first line of `body` in its author's own words, shortened and without the marks of a
/// heading, a list or bold: not one it quotes, nor one of a block of code or of HTML.
fn words_of(body: &str) -> Option<String> {
    let mut is_code = false;
    let words = without_html_comments(body).lines().find_map(|line| {
        let line = line.trim();
        let is_fence = line
            .strip_prefix("```")
            .is_some_and(|info| !info.contains('`'));
        is_code ^= is_fence;
        let is_rule = line.chars().all(|mark| "-*_#".contains(mark));
        if is_fence || is_code || is_rule || line.starts_with(['>', '<']) {
            return None;
        }

        let unmarked = line.trim_start_matches(['#', '-', '*']);
        let words = unmarked.strip_prefix(' ').unwrap_or(line);
        let words = without_links(&words.replace("**", ""));

        // An image may have none.
        (!words.trim().is_empty()).then_some(words)
    })?;

    Some(shortened(&crate::redact::tokens(&words), MAX_WORDS))
}

/// `line` with the words of each link to the web, `[words](https://…)`, in its place: code may read
/// as another.
fn without_links(line: &str) -> String {
    let mut shown = String::new();
    let mut rest = line;
    while let Some((before, link)) = rest.split_once("](") {
        let words = before
            .rfind('[')
            .filter(|_| link.starts_with("https://") || link.starts_with("http://"));
        let Some((start, (_, after))) = words.zip(link.split_once(')')) else {
            shown.push_str(before);
            shown.push_str("](");
            rest = link;
            continue;
        };

        shown.push_str(before[..start].trim_end_matches('!'));
        shown.push_str(&before[start + 1..]);
        rest = after;
    }
    shown.push_str(rest);

    shown
}

/// `body` without its HTML comments, which GitHub does not show.
fn without_html_comments(body: &str) -> String {
    let mut shown = String::new();
    let mut rest = body;
    while let Some((before, comment)) = rest.split_once("<!--") {
        shown.push_str(before);
        rest = comment.split_once("-->").map_or("", |(_, after)| after);
    }
    shown.push_str(rest);

    shown
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::hub::events::tests::make_pr;

    const SEEN: &str = "2026-12-01T10:00:00Z";
    const LATER: &str = "2026-12-01T11:00:00Z";

    fn pull(number: u64, updated_at: &str) -> HubItem {
        let mut item = make_pr(number, "h1");
        updated_at.clone_into(&mut item.updated_at);

        item
    }

    fn by_key(items: &[HubItem]) -> HashMap<(WorkKind, u64), HubItem> {
        items
            .iter()
            .map(|item| ((item.kind, item.number), item.clone()))
            .collect()
    }

    fn said(who: &str, at: &str, body: &str) -> Value {
        json!({
            "viewerDidAuthor": who == "me", "isMinimized": false, "body": body, "createdAt": at,
            "author": { "__typename": if who == "ci" { "Bot" } else { "User" }, "login": who },
        })
    }

    /// When [`SEEN`] was.
    fn seen() -> Option<u64> {
        parse_rfc3339_secs(SEEN)
    }

    /// [`super::mark_talk`] with none known to be the engineer's own.
    fn mark_talk(
        items: &mut [HubItem],
        prev: &HashMap<(WorkKind, u64), HubItem>,
        known_at: Option<u64>,
        ask: impl FnOnce(&str, &str) -> Option<Value>,
    ) {
        super::mark_talk(items, prev, known_at, &HashSet::new(), ask);
    }

    /// GitHub's reply for pull request 7: `pull`, with the parts it leaves out empty.
    fn replied(pull: &Value) -> Value {
        let mut whole = pull.clone();
        for part in ["comments", "reviews", "reviewThreads"] {
            if whole[part].is_null() {
                whole[part] = json!({ "nodes": [] });
            }
        }

        json!({ "data": { "repository": { "p7": whole } } })
    }

    /// Pull request 7 read at [`SEEN`], then changed at [`LATER`] and read as `reply`.
    fn after(reply: &Value) -> PullTalk {
        let mut first = [pull(7, SEEN)];
        mark_talk(&mut first, &HashMap::new(), seen(), |_, _| {
            panic!("nothing to ask")
        });

        let mut next = [pull(7, LATER)];
        mark_talk(&mut next, &by_key(&first), seen(), |_, _| {
            Some(replied(reply))
        });

        next[0].talk.clone().unwrap()
    }

    fn says(reply: &Value) -> Option<String> {
        after(reply).news.map(|news| news.says)
    }

    #[test]
    fn all_that_others_write_on_ones_own_pull_request_is_news() {
        let old = said("ann", "2026-12-01T09:00:00Z", "Old");
        let new = "2026-12-01T10:30:00Z";
        let one = |body: &str| json!({ "viewerDidAuthor": true, "comments": { "nodes": [old, said("ann", new, body)] } });

        assert_eq!(
            says(&one("> quoted\n\nWhy  not a map?\nMore")).as_deref(),
            Some("@ann commented: \u{201c}Why not a map?\u{201d}")
        );
        assert_eq!(says(&one("> only")).as_deref(), Some("@ann commented"));
        assert_eq!(says(&one("  ")), None);

        let mut hidden = said("ann", new, "Spam");
        hidden["isMinimized"] = json!(true);
        let quiet = json!({ "viewerDidAuthor": true, "comments": { "nodes": [
            old, said("me", new, "Mine"), said("ci", new, "Coverage"), hidden,
        ] } });
        assert_eq!(says(&quiet), None);

        let mut gone = said("ann", new, "Hm");
        gone["author"] = Value::Null;
        let mut review = said("bob", "", "Nearly");
        review["submittedAt"] = json!(new);
        let many = json!({
            "viewerDidAuthor": true,
            "comments": { "nodes": [gone] },
            "reviews": { "nodes": [review] },
            "reviewThreads": { "nodes": [{ "comments": { "nodes": [
                said("bob", new, "Here"), said("cy", LATER, "And here"),
            ] } }] },
        });
        assert_eq!(
            says(&many).as_deref(),
            Some("4 new comments, from someone, @bob and 1 other")
        );
    }

    #[test]
    fn on_anothers_pull_request_only_what_follows_ones_own_words_is_news() {
        let new = "2026-12-01T10:30:00Z";
        let mut reply = json!({
            "viewerDidAuthor": false,
            "comments": { "nodes": [said("ann", new, "To all")] },
            "reviewThreads": { "nodes": [
                { "comments": { "nodes": [said("ann", new, "Not to me"), said("me", new, "Hm")] } },
            ] },
        });
        assert_eq!(says(&reply), None);

        reply["reviewThreads"]["nodes"][0]["comments"]["nodes"]
            .as_array_mut()
            .unwrap()
            .push(said("ann", new, "Fixed"));
        assert_eq!(
            says(&reply).as_deref(),
            Some("@ann replied to you: \u{201c}Fixed\u{201d}")
        );
    }

    /// The review that GitHub's decision is of is told with its reviewer's words, and what others
    /// wrote apart from it.
    #[test]
    fn a_verdict_says_who_gave_it_and_why() {
        let new = "2026-12-01T10:30:00Z";
        let review = |who: &str, state: &str, body: &str| {
            let mut review = said(who, "", body);
            review["submittedAt"] = json!(new);
            review["state"] = json!(state);
            review["authorCanPushToRepository"] = json!(who != "eve");

            review
        };
        let told = |decision: &str, reviews: Vec<Value>, comments: Vec<Value>| {
            let mut talk = PullTalk {
                read_to: SEEN.to_owned(),
                news: None,
                verdict: None,
            };
            let pull = json!({
                "viewerDidAuthor": true,
                "reviews": { "nodes": reviews },
                "comments": { "nodes": comments },
            });
            talk.read(&pull, LATER, Some(decision));

            talk.verdict
                .map(|verdict| (verdict.says, verdict.others.map(|news| news.says)))
        };
        let of =
            |says: &str, others: Option<&str>| Some((says.to_owned(), others.map(str::to_owned)));
        let asks = "CHANGES_REQUESTED";
        let round = || review("ann", asks, "Round it");

        // Whatever others say of it, later or without a say in it.
        let all = vec![
            round(),
            review("bob", "APPROVED", ""),
            review("cy", asks, ""),
            {
                let mut after = review("cy", "APPROVED", "");
                after["submittedAt"] = json!(LATER);
                after
            },
            review("me", asks, ""),
            review("eve", asks, ""),
        ];
        assert_eq!(
            told(asks, all, vec![said("bob", new, "Hm")]),
            of(
                "@ann asked for changes: \u{201c}Round it\u{201d}",
                Some("@bob commented: \u{201c}Hm\u{201d}")
            )
        );
        let two = vec![said("ann", new, "One"), said("ann", new, "Two")];
        assert_eq!(
            told(asks, vec![round()], two),
            of("@ann asked for changes, with 3 comments", None)
        );
        assert_eq!(
            told("APPROVED", vec![review("ann", "APPROVED", "")], vec![]),
            of("@ann approved", None)
        );
        for none in ["me", "eve"] {
            let theirs = vec![review(none, "APPROVED", "")];
            assert_eq!(told("APPROVED", theirs, vec![]), None);
        }
    }

    /// Another window may take up a decision and what was written before or after it at once: it is
    /// told what it was not told yet, and nothing again.
    #[test]
    fn what_is_written_around_a_verdict_is_told_beside_it() {
        let (first, second) = ("2026-12-01T10:20:00Z", "2026-12-01T10:40:00Z");
        let comment = json!({ "viewerDidAuthor": true, "comments": { "nodes": [
            said("bob", "2026-12-01T10:10:00Z", "Hm"),
        ] } });
        let mut approval = said("ann", "", "");
        approval["submittedAt"] = json!("2026-12-01T10:30:00Z");
        approval["state"] = json!("APPROVED");
        approval["authorCanPushToRepository"] = json!(true);
        let approved = json!({ "viewerDidAuthor": true, "reviews": { "nodes": [approval] } });
        let before = PullTalk {
            read_to: SEEN.to_owned(),
            news: None,
            verdict: None,
        };

        let mut talk = before.clone();
        talk.read(&comment, first, None);
        let told = talk.clone();
        talk.read(&approved, second, Some("APPROVED"));
        let verdict = talk.verdict_since(Some(&before), "APPROVED").unwrap();
        let others = verdict.others_since(Some(&before)).unwrap();
        assert_eq!(others.says, "@bob commented: \u{201c}Hm\u{201d}");
        assert_eq!(verdict.others_since(Some(&told)), None);

        let after = json!({ "viewerDidAuthor": true, "comments": { "nodes": [
            said("cy", LATER, "Late"),
        ] } });
        talk.read(&after, LATER, Some("APPROVED"));
        let verdict = talk.verdict_since(Some(&told), "APPROVED").unwrap();
        let others = verdict.others_since(Some(&told)).unwrap();
        assert_eq!(others.says, "@cy commented: \u{201c}Late\u{201d}");
    }

    /// Written before the last read, and sent with its review after it.
    #[test]
    fn a_comment_of_a_review_is_as_new_as_the_review() {
        let mut held = said("ann", "2026-12-01T09:00:00Z", "Held");
        held["pullRequestReview"] = json!({ "submittedAt": "2026-12-01T10:30:00Z" });
        let reply = json!({
            "viewerDidAuthor": true,
            "reviewThreads": { "nodes": [{ "comments": { "nodes": [held] } }] },
        });

        assert!(says(&reply).is_some());
    }

    #[test]
    fn what_was_not_read_is_asked_about_again_and_what_was_is_not() {
        let mut first = [pull(7, SEEN)];
        mark_talk(&mut first, &HashMap::new(), seen(), |_, _| None);
        let mut unread = [pull(7, LATER)];
        mark_talk(&mut unread, &by_key(&first), seen(), |_, _| None);
        assert_eq!(unread[0].talk, first[0].talk);

        // One written while GitHub was read is not told twice.
        let mut read = [pull(7, LATER)];
        let last = "2026-12-01T11:00:05Z";
        mark_talk(&mut read, &by_key(&unread), seen(), |_, query| {
            assert!(query.contains("p7: pullRequest(number: 7)"), "{query}");

            Some(replied(&json!({
                "viewerDidAuthor": true, "comments": { "nodes": [said("ann", last, "Hi")] },
            })))
        });
        let mut again = [pull(7, last)];
        mark_talk(&mut again, &by_key(&read), seen(), |_, _| {
            panic!("nothing new")
        });
        assert_eq!(again[0].talk, read[0].talk);
        assert!(again[0].talk.as_ref().unwrap().news.is_some());
    }

    /// One opened since the last fetch is read from its start; one opened before it and seen only
    /// now, such as one opened again, is not.
    #[test]
    fn a_pull_request_opened_since_the_last_fetch_is_read_from_its_start() {
        let known = by_key(&[pull(7, SEEN)]);
        let mut opened = pull(6, LATER);
        "2026-12-01T10:30:00Z".clone_into(&mut opened.created_at);
        let mut next = [opened, pull(7, SEEN), pull(8, LATER)];

        mark_talk(&mut next, &known, seen(), |_, query| {
            assert!(query.contains("p6:") && !query.contains("p8:"), "{query}");

            None
        });
    }

    /// What was said while nothing was news counts as read.
    #[test]
    fn what_was_said_while_nothing_was_news_is_not_told_later() {
        let mut next = [pull(7, SEEN)];
        mark_talk(&mut next, &HashMap::new(), seen(), |_, _| None);
        let mut later = [pull(7, LATER)];
        mark_talk(&mut later, &by_key(&next), None, |_, _| panic!("no news"));

        assert_eq!(later[0].talk.as_ref().unwrap().read_to, LATER);
    }

    #[test]
    fn ones_own_are_asked_about_first_then_the_longest_waiting() {
        let numbers = 1..=12_u64;
        let known: Vec<HubItem> = numbers.clone().map(|number| pull(number, SEEN)).collect();
        let mut first = known.clone();
        mark_talk(&mut first, &HashMap::new(), seen(), |_, _| None);
        let mut next: Vec<HubItem> = numbers
            .map(|number| pull(number, &format!("2026-12-01T11:{number:02}:00Z")))
            .collect();

        super::mark_talk(
            &mut next,
            &by_key(&first),
            seen(),
            &HashSet::from([12]),
            |_, query| {
                assert!(query.contains("p12:") && query.contains("p9:"), "{query}");
                assert!(!query.contains("p10:"), "{query}");

                None
            },
        );
    }

    /// GitHub leaves out a part it failed on: that pull request is asked about again.
    #[test]
    fn a_reply_with_a_part_missing_is_not_taken_as_read() {
        let mut first = [pull(7, SEEN)];
        mark_talk(&mut first, &HashMap::new(), seen(), |_, _| None);
        let mut next = [pull(7, LATER)];
        mark_talk(&mut next, &by_key(&first), seen(), |_, _| {
            let mut reply = replied(&json!({ "viewerDidAuthor": true }));
            reply["data"]["repository"]["p7"]["reviews"] = Value::Null;

            Some(reply)
        });

        assert_eq!(next[0].talk, first[0].talk);
    }

    /// Two windows read apart: neither tells again what it told, nor goes back.
    #[test]
    fn a_read_another_window_made_is_told_only_where_it_is_later() {
        let read = |to: &str, at: &str| PullTalk {
            read_to: to.to_owned(),
            news: Some(TalkNews {
                at: at.to_owned(),
                says: format!("to {at}"),
            }),
            verdict: None,
        };
        let held = read("3", "3");

        assert_eq!(read("1", "1").or_later(Some(&held)), held);
        assert_eq!(read("3", "2").news_since(Some(&held)), None);
        assert!(read("4", "4").news_since(Some(&held)).is_some());
        assert!(read("4", "4").news_since(None).is_some());
    }

    #[test]
    fn the_words_told_are_the_ones_github_shows() {
        let told = |body: &str| words_of(body).unwrap_or_default();

        assert_eq!(
            told("<!-- a\nnote -->\n## **Risk:** `a` leaks"),
            "Risk: `a` leaks"
        );
        assert_eq!(told("```suggestion\nlet a = 1;\n```\nSo?"), "So?");
        assert_eq!(told("```suggestion\nlet a = 1;\n```"), "");
        assert_eq!(told("---\n```a``` leaks"), "```a``` leaks");
        assert_eq!(told("- Rename it"), "Rename it");
        assert_eq!(told("#123 is the cause"), "#123 is the cause");
        assert_eq!(told("-1 from me"), "-1 from me");
        assert_eq!(
            told("See [the log](https://x.y) of [a]"),
            "See the log of [a]"
        );
        assert_eq!(told("![shot](https://x.y/a.png) a](b"), "shot a](b");
        assert_eq!(told("`on[i](httpGet)` is not"), "`on[i](httpGet)` is not");
        assert_eq!(told("![](https://x.y/a.png)\nSo"), "So");
    }
}
