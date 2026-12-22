//! Which pull request closes which issue: the closing keywords (`Fixes #12`) in the pull
//! requests' titles and bodies, read as GitHub reads them.

use std::collections::HashMap;

use serde::Serialize;

use super::HubItem;
use crate::github::closing::{
    KEYWORDS, is_closing_fence, parse_opening_fence, skip_inline_code_span,
};
use crate::lane::WorkKind;

/// Open GitHub pull request in the same repository that links and closes a Hub issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HubLinkedPr {
    pub(crate) number: u64,
    pub(crate) url: String,
    pub(crate) is_draft: bool,
}

/// Extracts unique issue numbers closed by a pull request's body or title in the same repository.
pub(super) fn pr_closing_issues(pr: &HubItem) -> Vec<u64> {
    let repo = pr_repo_identity(&pr.url);
    let mut issues = closing_issue_numbers(&pr.body, repo);
    for num in closing_issue_numbers(&pr.title, repo) {
        if !issues.contains(&num) {
            issues.push(num);
        }
    }

    issues
}

/// Keeps `pr` in `by_issue` for each of `issues` it closes, unless a better one is there: one
/// ready for review before a draft, then the newest.
fn keep_best(by_issue: &mut HashMap<u64, HubLinkedPr>, pr: &HubItem, issues: &[u64]) {
    for &issue in issues {
        let better = by_issue
            .get(&issue)
            .is_none_or(|kept| (!pr.is_draft, pr.number) > (!kept.is_draft, kept.number));
        if better {
            by_issue.insert(
                issue,
                HubLinkedPr {
                    number: pr.number,
                    url: pr.url.clone(),
                    is_draft: pr.is_draft,
                },
            );
        }
    }
}

/// Stamps `linked_issues` on pull requests and `linked_pr` on every open issue in `items` that
/// is closed by an open pull request in the same list.
pub(super) fn stamp_linked_prs(items: &mut [HubItem]) {
    let mut by_issue = HashMap::new();
    for pr in items.iter_mut().filter(|i| i.kind == WorkKind::PullRequest) {
        pr.linked_issues = pr_closing_issues(pr);
        keep_best(&mut by_issue, pr, &pr.linked_issues);
    }

    if by_issue.is_empty() {
        return;
    }

    for issue in items.iter_mut().filter(|i| i.kind == WorkKind::Issue) {
        issue.linked_pr = by_issue.get(&issue.number).cloned();
    }
}

/// Stamps on `item` what it is linked to: on an issue, the best of `prs`, its repository's open
/// pull requests, that closes it; on a pull request, the issues it closes.
pub(super) fn stamp_link(item: &mut HubItem, prs: &[HubItem]) {
    if item.kind == WorkKind::Issue {
        item.linked_pr = linked_prs_by_issue(prs).remove(&item.number);
    } else {
        item.linked_issues = pr_closing_issues(item);
    }
}

/// Maps open issue numbers in one repository's item list to the best open pull request that
/// references them with a GitHub closing keyword ([`keep_best`]).
pub(super) fn linked_prs_by_issue(items: &[HubItem]) -> HashMap<u64, HubLinkedPr> {
    let mut by_issue = HashMap::new();
    for pr in items.iter().filter(|i| i.kind == WorkKind::PullRequest) {
        keep_best(&mut by_issue, pr, &pr_closing_issues(pr));
    }

    by_issue
}

/// Extracts `(host, owner/repo)` from a GitHub pull request URL
/// (`https://<host>/<owner>/<repo>/pull/<n>`).
fn pr_repo_identity(url: &str) -> Option<(&str, &str)> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let (host, path) = rest.split_once('/')?;
    if host.is_empty() || host.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }

    let (slug, _) = path.split_once("/pull/")?;
    if slug.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }

    let mut parts = slug.split('/');
    parts.next().filter(|owner| !owner.is_empty())?;
    parts.next().filter(|repo| !repo.is_empty())?;

    parts.next().is_none().then_some((host, slug))
}

/// Extracts unique issue numbers closed by GitHub closing keywords (`close`, `closes`, `closed`,
/// `fix`, `fixes`, `fixed`, `resolve`, `resolves`, `resolved`) in `text`, ignoring fenced code
/// blocks, inline code spans, and cross-repository references that do not match `repo`
/// (`(host, owner/repo)`). A keyword Postil defused ([`crate::github::closing::defuse`]) is no
/// keyword here either, as it is none to GitHub.
pub(crate) fn closing_issue_numbers(text: &str, repo: Option<(&str, &str)>) -> Vec<u64> {
    let mut out = Vec::new();
    let mut active_fence: Option<(u8, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(fence) = active_fence {
            if is_closing_fence(trimmed, fence) {
                active_fence = None;
            }
            continue;
        }

        if let Some(fence) = parse_opening_fence(trimmed) {
            active_fence = Some(fence);
            continue;
        }

        collect_line_closing_issues(line, repo, &mut out);
    }

    out
}

/// Adds to `out` the issues closed by the keywords of `line`, one outside any code block
/// ([`closing_issue_numbers`]).
fn collect_line_closing_issues(line: &str, repo: Option<(&str, &str)>, out: &mut Vec<u64>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            i = skip_inline_code_span(bytes, i);
            continue;
        }

        let at_word_start =
            i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if !at_word_start || !bytes[i].is_ascii_alphabetic() {
            i += 1;
            continue;
        }

        let rest = &line[i..];
        let keyword = KEYWORDS.iter().find(|kw| {
            rest.get(..kw.len())
                .is_some_and(|word| word.eq_ignore_ascii_case(kw))
        });
        let Some(kw_len) = keyword.map(|kw| kw.len()) else {
            i += 1;
            continue;
        };
        let after_kw = &rest[kw_len..];
        let after_colon = after_kw.strip_prefix(':');
        let had_colon = after_colon.is_some();
        let sep = after_colon.unwrap_or(after_kw);

        let ws_len = sep
            .bytes()
            .take_while(|b| matches!(b, b' ' | b'\t'))
            .count();
        if !had_colon && ws_len == 0 {
            i += kw_len;
            continue;
        }

        let target = &sep[ws_len..];
        if let Some((num, consumed)) = parse_closing_issue_ref(target, repo) {
            if !out.contains(&num) {
                out.push(num);
            }
            i += kw_len + usize::from(had_colon) + ws_len + consumed;
        } else {
            i += kw_len;
        }
    }
}

/// The issue of `repo` that `target`, the text after a closing keyword, starts by naming, and
/// how many bytes name it.
fn parse_closing_issue_ref(target: &str, repo: Option<(&str, &str)>) -> Option<(u64, usize)> {
    if let Some(after_hash) = target.strip_prefix('#') {
        let (num, digits_len) = parse_issue_digits(after_hash, false)?;

        return Some((num, 1 + digits_len));
    }

    let (expected_host, expected_slug) = repo?;
    let url = target
        .strip_prefix("https://")
        .or_else(|| target.strip_prefix("http://"));
    if let Some(url) = url {
        let (host, path) = url.split_once('/')?;
        let (slug, after_issues) = path.split_once("/issues/")?;
        if !host.eq_ignore_ascii_case(expected_host) || !is_slug(slug, expected_slug) {
            return None;
        }

        let (num, digits_len) = parse_issue_digits(after_issues, true)?;

        return Some((num, target.len() - after_issues.len() + digits_len));
    }

    // Same-repo shorthand `<owner>/<repo>#<n>`.
    let (slug, after_hash) = target.split_once('#')?;
    if !is_slug(slug, expected_slug) {
        return None;
    }

    let (num, digits_len) = parse_issue_digits(after_hash, false)?;

    Some((num, slug.len() + 1 + digits_len))
}

/// Whether `slug` is an `owner/repo`, and the `expected` one.
fn is_slug(slug: &str, expected: &str) -> bool {
    slug.eq_ignore_ascii_case(expected)
        && slug.split('/').count() == 2
        && !slug.bytes().any(|b| b.is_ascii_whitespace())
}

/// The issue number `s` starts with, and its length in bytes. `None` when a word goes on from
/// it, or, in a URL (`is_url`), a fragment.
fn parse_issue_digits(s: &str, is_url: bool) -> Option<(u64, usize)> {
    let digits_len = s.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return None;
    }

    if let Some(&next) = s.as_bytes().get(digits_len)
        && (next.is_ascii_alphanumeric() || next == b'_' || (is_url && next == b'#'))
    {
        return None;
    }

    let num = s[..digits_len].parse::<u64>().ok().filter(|&n| n >= 1)?;

    Some((num, digits_len))
}

/// Extracts a PR number from either a bare numeric string (`"42"`) or a GitHub PR URL
/// (`"https://github.com/o/r/pull/42/files?..."`).
pub(super) fn pr_number_of_target(target: &str) -> Option<u64> {
    if let Ok(n) = target.trim().parse::<u64>() {
        return Some(n);
    }

    let after = target.split_once("/pull/")?.1;
    let digits: String = after.chars().take_while(char::is_ascii_digit).collect();

    digits.parse::<u64>().ok()
}
