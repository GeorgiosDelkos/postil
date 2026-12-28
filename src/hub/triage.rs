//! Deterministic triage of a Hub item: its priority score and tier, the reasons for them,
//! the architecture map components it names, and the lane recommended for it.

use crate::github::{GhIssue, GhPr};
use crate::hub::{HubItem, Priority, SettledChecks};
use crate::lane::{Lane, WorkKind};
use crate::memory::HubMemoryHit;

/// Evaluates an open GitHub Issue deterministically + with `hippius-mem` context.
pub(crate) fn evaluate_issue(
    repo_path: &str,
    repo_name: &str,
    issue: GhIssue,
    memories: Vec<HubMemoryHit>,
    components: &[String],
) -> HubItem {
    let item = unscored_item(repo_path, repo_name, WorkKind::Issue, issue);

    re_score_item(item, memories, components)
}

/// Evaluates an open GitHub Pull Request deterministically + with `hippius-mem` context.
pub(crate) fn evaluate_pr(
    repo_path: &str,
    repo_name: &str,
    pr: GhPr,
    memories: Vec<HubMemoryHit>,
    components: &[String],
) -> HubItem {
    let given = |field: String| (!field.is_empty()).then_some(field);
    let revision = format!("{}:{}", pr.updated_at, pr.head_oid);
    let head_oid = given(pr.head_oid);
    let checks_state = given(pr.checks_state);
    let settled_checks = SettledChecks::of(checks_state.as_deref(), head_oid.as_ref());
    let listed = GhIssue {
        number: pr.number,
        title: pr.title,
        body: pr.body,
        url: pr.url,
        labels: pr.labels,
        assignees: pr.assignees,
        author: pr.author,
        created_at: pr.created_at,
        updated_at: pr.updated_at,
    };
    let item = HubItem {
        head_ref: given(pr.head_ref),
        head_oid,
        base_ref: given(pr.base_ref),
        is_draft: pr.is_draft,
        is_fork: pr.is_cross_repository,
        known_mergeable: Some(pr.mergeable.clone())
            .filter(|said| !matches!(said.as_str(), "" | "UNKNOWN")),
        mergeable: given(pr.mergeable),
        merge_state: given(pr.merge_state),
        auto_merge: pr.auto_merge,
        review_decision: given(pr.review_decision),
        checks_state,
        checks: pr.checks,
        additions: pr.additions,
        deletions: pr.deletions,
        changed_files: pr.changed_files,
        settled_checks,
        revision,
        ..unscored_item(repo_path, repo_name, WorkKind::PullRequest, listed)
    };

    re_score_item(item, memories, components)
}

/// The item of `kind` with what GitHub lists of an issue and a pull request alike, and nothing
/// else: its priority and lane are for [`re_score_item`] to say.
fn unscored_item(repo_path: &str, repo_name: &str, kind: WorkKind, listed: GhIssue) -> HubItem {
    HubItem {
        repo_path: repo_path.to_owned(),
        repo_name: repo_name.to_owned(),
        kind,
        number: listed.number,
        title: listed.title,
        body: listed.body,
        url: listed.url,
        labels: listed.labels,
        assignees: listed.assignees,
        author: listed.author,
        created_at: listed.created_at,
        revision: listed.updated_at.clone(),
        updated_at: listed.updated_at,
        head_ref: None,
        head_oid: None,
        base_ref: None,
        is_draft: false,
        is_fork: false,
        mergeable: None,
        known_mergeable: None,
        merge_state: None,
        auto_merge: false,
        in_merge_queue: false,
        github_links: Vec::new(),
        merge_method: None,
        can_approve: false,
        review_asked: None,
        talk: None,
        review_decision: None,
        checks_state: None,
        checks: Vec::new(),
        additions: 0,
        deletions: 0,
        changed_files: 0,
        priority: Priority::P2,
        priority_score: 50,
        priority_reason: String::new(),
        recommended_lane: Lane::Middle,
        lane_reason: String::new(),
        memories: Vec::new(),
        affected_components: Vec::new(),
        memories_checked: false,
        ci_failure_excerpt: None,
        settled_checks: None,
        created_here: false,
        pipeline: None,
        linked_pr: None,
        linked_issues: Vec::new(),
        ai_evaluation: None,
        brief: None,
        own_review: None,
        ai_evaluating: false,
        ai_eval_error: None,
        settling: false,
        head_as_of: None,
        blocked_by: Vec::new(),
    }
}

/// Computes priority score (`0..=100`), tier (`P0..P3`), rationale, affected architecture map
/// components, and recommended execution lane (`Easy` / `Middle` / `Hard`).
pub(super) fn re_score_item(
    mut item: HubItem,
    memories: Vec<HubMemoryHit>,
    components: &[String],
) -> HubItem {
    let title_lower = item.title.to_ascii_lowercase();
    let body_end = item
        .body
        .char_indices()
        .nth(1200)
        .map_or(item.body.len(), |(at, _)| at);

    let labels = item.labels.join(" ");
    let mut haystack = [
        item.title.as_str(),
        " ",
        &labels,
        " ",
        &item.body[..body_end],
    ]
    .concat();
    haystack.make_ascii_lowercase();

    let labels_lower: Vec<String> = item.labels.iter().map(|l| l.to_ascii_lowercase()).collect();

    let mut score: i32 = match item.kind {
        WorkKind::PullRequest if !item.is_draft => 58,
        WorkKind::PullRequest => 42,
        WorkKind::Issue => 50,
    };
    let mut reasons: Vec<String> = Vec::new();
    score += score_severity_signals(&labels_lower, &haystack, &mut reasons);

    let arch_signal = has_architectural_signal(&labels_lower, &title_lower, &haystack);
    if arch_signal {
        score += 8;
        reasons.push("architectural/high-risk scope".to_owned());
    }

    if item.kind == WorkKind::PullRequest {
        score += score_pr_signals(&item, &mut reasons);
    }

    if has_any(&labels_lower, LOW_URGENCY_LABELS) && score < 70 {
        score -= 18;
        reasons.push("low-urgency docs/chore".to_owned());
    }

    if !memories.is_empty() {
        let boost = i32::try_from(memories.len().min(3)).unwrap_or(3) * 6;
        score += boost;
        reasons.push(format!(
            "matches {} team memor{}",
            memories.len(),
            if memories.len() == 1 { "y" } else { "ies" }
        ));
    }

    let affected_components: Vec<String> = components
        .iter()
        .filter(|comp| {
            if comp.len() < 3 {
                return false;
            }
            if comp.bytes().any(|b| b.is_ascii_uppercase()) {
                contains_word(&haystack, &comp.to_ascii_lowercase())
            } else {
                contains_word(&haystack, comp)
            }
        })
        .take(5)
        .cloned()
        .collect();
    if affected_components.len() >= 2 {
        score += 6;
        reasons.push(format!(
            "spans {} map components",
            affected_components.len()
        ));
    }

    let final_score = u8::try_from(score.clamp(5, 100)).unwrap_or(50);
    let priority = match final_score {
        82..=100 => Priority::P0,
        64..=81 => Priority::P1,
        42..=63 => Priority::P2,
        _ => Priority::P3,
    };

    let (recommended_lane, lane_reason) = recommend_lane(
        &item,
        priority,
        arch_signal,
        &memories,
        &affected_components,
        &title_lower,
        &haystack,
        &labels_lower,
    );

    let priority_reason = if reasons.is_empty() {
        match item.kind {
            WorkKind::Issue => "Standard open issue".to_owned(),
            WorkKind::PullRequest => "Open pull request".to_owned(),
        }
    } else {
        reasons.join(" · ")
    };

    item.priority = priority;
    item.priority_score = final_score;
    item.priority_reason = priority_reason;
    item.recommended_lane = recommended_lane;
    item.lane_reason = lane_reason;
    item.memories = memories;
    item.affected_components = affected_components;

    preserve_matching_ai_evaluation(item)
}

/// Keeps an existing AI evaluation's priority/lane intact across cache reloads and memory-only
/// refreshes when it still matches `item.revision`, or drops it if the item moved on.
fn preserve_matching_ai_evaluation(mut item: HubItem) -> HubItem {
    if let Some(eval) = item.ai_evaluation.clone() {
        if eval.issue_revision == item.revision {
            item.apply_ai_evaluation(eval);
        } else {
            item.ai_evaluation = None;
        }
    }
    item
}

const LOW_URGENCY_LABELS: &[&str] = &[
    "p3",
    "low",
    "docs",
    "documentation",
    "chore",
    "good first issue",
    "typo",
];

/// Returns true when `needle` appears in `haystack` bounded by non-alphanumeric characters,
/// preventing substring false positives such as `"race"` matching `"trace"` or `"auth"` matching
/// `"author"`. Both inputs must already be ASCII-lowercased.
fn contains_word(haystack: &str, needle: &str) -> bool {
    starts_a_word(haystack, needle, true)
}

/// Returns true when `prefix` appears in `haystack` starting at a word boundary (non-alphanumeric
/// character or start of string), allowing inflected suffixes such as `crashes`/`crashed`,
/// `panicked`, `deadlocks`, `regressions`, `migrations`, or `bugs`, while still blocking false
/// substring hits like `"debug"` matching `"bug"` or `"trace"` matching `"race"`.
fn contains_word_prefix(haystack: &str, prefix: &str) -> bool {
    starts_a_word(haystack, prefix, false)
}

/// Whether `needle` appears in `haystack` where a word starts (after a non-alphanumeric
/// character, or at the start), and, when `whole`, ends where the word does too.
fn starts_a_word(haystack: &str, needle: &str, whole: bool) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }

    let bytes = haystack.as_bytes();
    let step = needle.chars().next().map_or(1, char::len_utf8);
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let end = pos + needle.len();
        let left_ok = pos == 0 || !bytes[pos - 1].is_ascii_alphanumeric();
        let right_ok = !whole || end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }

        start = pos + step;
    }

    false
}

fn has_any(labels_lower: &[String], needles: &[&str]) -> bool {
    labels_lower
        .iter()
        .any(|label| needles.iter().any(|needle| contains_word(label, needle)))
}

fn has_any_prefix(labels_lower: &[String], prefixes: &[&str]) -> bool {
    labels_lower.iter().any(|label| {
        prefixes
            .iter()
            .any(|prefix| contains_word_prefix(label, prefix))
    })
}

fn has_any_word(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| contains_word(text, needle))
}

fn has_any_word_prefix(text: &str, prefixes: &[&str]) -> bool {
    prefixes
        .iter()
        .any(|prefix| contains_word_prefix(text, prefix))
}

fn has_architectural_signal(labels_lower: &[String], title_lower: &str, haystack: &str) -> bool {
    has_any(
        labels_lower,
        &[
            "architecture",
            "security",
            "concurrency",
            "breaking",
            "rfc",
            "hard",
        ],
    ) || has_any_word_prefix(
        haystack,
        &[
            "architectur",
            "concurren",
            "deadlock",
            "race condition",
            "data race",
            "lock order",
            "encrypt",
            "distributed",
            "breaking change",
        ],
    ) || has_any_word_prefix(
        title_lower,
        &[
            "refactor",
            "migration",
            "protocol",
            "authenticat",
            "authoriz",
        ],
    ) || has_any_word(title_lower, &["auth"])
}

fn score_severity_signals(
    labels_lower: &[String],
    haystack: &str,
    reasons: &mut Vec<String>,
) -> i32 {
    if has_any(
        labels_lower,
        &["p0", "critical", "urgent", "security", "sev0", "sev1"],
    ) || has_any_word_prefix(
        haystack,
        &[
            "security",
            "vulnerabilit",
            "deadlock",
            "data loss",
            "crash",
            "panic",
        ],
    ) {
        reasons.push("critical/security or stability signal".to_owned());
        32
    } else if has_any(labels_lower, &["p1", "high", "blocker"])
        || has_any_prefix(labels_lower, &["bug", "regression"])
        || has_any_word_prefix(
            haystack,
            &[
                "regression",
                "race condition",
                "data race",
                "broken",
                "memory leak",
            ],
        )
    {
        reasons.push("high-priority bug or regression".to_owned());
        18
    } else {
        0
    }
}

fn score_pr_signals(item: &HubItem, reasons: &mut Vec<String>) -> i32 {
    let mut delta = 0;
    if item.checks_state.as_deref() == Some("failing") {
        delta += 12;
        reasons.push("CI failing".to_owned());
    }

    if item.mergeable.as_deref() == Some("CONFLICTING") {
        delta += 10;
        reasons.push("merge conflict".to_owned());
    }

    if item.review_decision.as_deref() == Some("CHANGES_REQUESTED") {
        delta += 10;
        reasons.push("changes requested".to_owned());
    } else if !item.is_draft && item.review_decision.as_deref() != Some("APPROVED") {
        delta += 6;
        reasons.push("ready for review".to_owned());
    }

    delta
}

/// Canonical labels signaling an item requires a human decision rather than autonomous writes.
/// Matched exactly (trimmed, ASCII case-insensitive) so component labels like `area/design` or
/// `design-system` are not falsely treated as open design decisions.
pub(crate) const DECISION_LABELS: &[&str] = &[
    "question",
    "discussion",
    "needs-decision",
    "needs decision",
    "proposal",
    "design",
    "rfc",
    "needs-info",
    "needs info",
    "needs-triage",
    "spike",
];

/// Returns the first label in `labels` that names a human-decision signal ([`DECISION_LABELS`]).
pub(crate) fn decision_label_match(labels: &[String]) -> Option<String> {
    labels
        .iter()
        .find(|label| {
            let trimmed = label.trim();
            !trimmed.is_empty()
                && DECISION_LABELS
                    .iter()
                    .any(|needle| needle.eq_ignore_ascii_case(trimmed))
        })
        .cloned()
}

fn has_decision_signal(labels: &[String], title_lower: &str, haystack: &str) -> bool {
    decision_label_match(labels).is_some()
        || has_any_word(
            haystack,
            &[
                "should we",
                "open question",
                "needs decision",
                "which approach",
                "option a",
                "option 1",
                "tradeoff",
                "trade-off",
                "brainstorm",
            ],
        )
        || title_lower.starts_with("rfc:")
        || title_lower.starts_with("proposal:")
        || title_lower.trim_end().ends_with('?')
}

/// True when an issue has almost no description and its title does not name a self-contained
/// typo/wording tweak, making it too underspecified for blind Easy-lane automation.
fn is_underspecified_issue(item: &HubItem, title_lower: &str) -> bool {
    if item.kind != WorkKind::Issue {
        return false;
    }

    let body_non_ws = item.body.chars().filter(|c| !c.is_whitespace()).count();
    if body_non_ws >= 20 {
        return false;
    }

    !has_any_word(
        title_lower,
        &["typo", "tooltip", "readme", "comment only", "wording"],
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper split out of `re_score_item` to keep both functions concise"
)]
fn recommend_lane(
    item: &HubItem,
    priority: Priority,
    arch_signal: bool,
    memories: &[HubMemoryHit],
    affected_components: &[String],
    title_lower: &str,
    haystack: &str,
    labels_lower: &[String],
) -> (Lane, String) {
    let churn = item.additions.saturating_add(item.deletions);
    let large_pr = item.kind == WorkKind::PullRequest && (churn > 400 || item.changed_files > 10);
    let multi_component = affected_components.len() >= 3;
    let hard_signal = large_pr
        || multi_component
        || (priority != Priority::P3 && (arch_signal || priority == Priority::P0));

    let easy_signal = !hard_signal
        && !has_decision_signal(&item.labels, title_lower, haystack)
        && !is_underspecified_issue(item, title_lower)
        && !matches!(priority, Priority::P0 | Priority::P1)
        && (has_any(
            labels_lower,
            &[
                "typo",
                "docs",
                "documentation",
                "trivial",
                "good first issue",
                "chore",
            ],
        ) || has_any_word(
            title_lower,
            &[
                "typo",
                "rename",
                "tooltip",
                "readme",
                "comment only",
                "wording",
            ],
        ) || (item.kind == WorkKind::PullRequest
            && churn > 0
            && churn <= 35
            && item.changed_files <= 2
            && memories.is_empty()));

    if hard_signal {
        let reason = if large_pr {
            format!(
                "Large PR (+{} -{} across {} files) — 2 Frontier audits + synthesis judge recommended",
                item.additions, item.deletions, item.changed_files
            )
        } else if multi_component {
            format!(
                "Spans {} architecture components — 2 Frontier models for planning & judging + dual review recommended",
                affected_components.len()
            )
        } else if priority == Priority::P0 && !arch_signal {
            "Critical (P0) issue — 2 Frontier models for planning & judging + dual review recommended"
                .to_owned()
        } else {
            "High-risk/architectural scope — 2 Frontier models for planning & judging + dual review recommended".to_owned()
        };
        (Lane::Hard, reason)
    } else if easy_signal {
        (
            Lane::Easy,
            "Small, low-risk change — single agent direct execution with no extra review needed"
                .to_owned(),
        )
    } else {
        (
            Lane::Middle,
            "Standard scope — main agent plus an independent peer review pass recommended"
                .to_owned(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::tests::sample_issue;

    #[test]
    fn critical_concurrency_issue_with_memories_ranks_p0_and_hard_lane() {
        let issue = sample_issue(
            84,
            "Race condition in worktree eviction lock order",
            &["bug", "critical"],
        );

        let memories = vec![
            HubMemoryHit {
                id: "mem_01K9".to_owned(),
                summary: "Slots lock order invariant".to_owned(),
                kind: Some("decision".to_owned()),
            },
            HubMemoryHit {
                id: "mem_01J4".to_owned(),
                summary: "Eviction thread lock gotcha".to_owned(),
                kind: Some("gotcha".to_owned()),
            },
        ];
        let item = evaluate_issue("/tmp/r", "postil", issue, memories, &[]);
        assert_eq!(item.priority, Priority::P0);
        assert!(item.priority_score >= 82);
        assert_eq!(item.recommended_lane, Lane::Hard);
    }

    #[test]
    fn typo_issue_ranks_low_and_recommends_easy_lane() {
        let issue = sample_issue(86, "Fix typo in Settings tooltip", &["docs", "typo"]);
        let item = evaluate_issue("/tmp/r", "postil", issue, Vec::new(), &[]);
        assert_eq!(item.priority, Priority::P3);
        assert_eq!(item.recommended_lane, Lane::Easy);
    }

    #[test]
    fn large_pr_recommends_hard_lane_and_small_pr_recommends_easy_lane() {
        let big = GhPr {
            number: 12,
            title: "Rewrite scheduler".to_owned(),
            body: String::new(),
            url: "https://github.com/org/repo/pull/12".to_owned(),
            labels: Vec::new(),
            assignees: Vec::new(),
            author: "bob".to_owned(),
            head_ref: "feat/sched".to_owned(),
            head_oid: "abc".to_owned(),
            base_ref: "main".to_owned(),
            is_draft: false,
            is_cross_repository: false,
            mergeable: "MERGEABLE".to_owned(),
            merge_state: String::new(),
            auto_merge: false,
            review_decision: String::new(),
            checks_state: "failing".to_owned(),
            checks: Vec::new(),
            additions: 450,
            deletions: 120,
            changed_files: 14,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let evaluated_big = evaluate_pr("/tmp/r", "postil", big, Vec::new(), &[]);
        assert_eq!(evaluated_big.recommended_lane, Lane::Hard);
        assert_eq!(evaluated_big.priority, Priority::P1);

        let small = GhPr {
            number: 13,
            title: "Update README badge".to_owned(),
            body: String::new(),
            url: "https://github.com/org/repo/pull/13".to_owned(),
            labels: vec!["docs".to_owned()],
            assignees: Vec::new(),
            author: "bob".to_owned(),
            head_ref: "docs/badge".to_owned(),
            head_oid: "def".to_owned(),
            base_ref: "main".to_owned(),
            is_draft: false,
            is_cross_repository: false,
            mergeable: "MERGEABLE".to_owned(),
            merge_state: String::new(),
            auto_merge: false,
            review_decision: String::new(),
            checks_state: "passing".to_owned(),
            checks: Vec::new(),
            additions: 4,
            deletions: 2,
            changed_files: 1,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let evaluated_small = evaluate_pr("/tmp/r", "postil", small, Vec::new(), &[]);
        assert_eq!(evaluated_small.recommended_lane, Lane::Easy);
    }

    #[test]
    fn substring_words_do_not_falsely_trigger_hard_lane_or_components() {
        let mut issue = sample_issue(82, "Page e2e tests fail intermittently on CI", &[]);
        issue.body = "Stack trace from the test runner authored by CI. \
                      The dialog bitmap timed out before graceful shutdown."
            .to_owned();

        let components = vec!["run".to_owned(), "log".to_owned(), "map".to_owned()];
        let item = evaluate_issue("/tmp/r", "postil", issue, Vec::new(), &components);
        assert_eq!(item.priority, Priority::P2);
        assert_eq!(item.recommended_lane, Lane::Middle);
        assert_eq!(item.affected_components, Vec::<String>::new());
    }

    #[test]
    fn p0_crash_recommends_hard_lane_and_p1_bug_is_not_downgraded_to_easy() {
        let mut crash = sample_issue(90, "App crash on empty workspace", &["bug"]);
        crash.body = "Crashes immediately on startup.".to_owned();
        let evaluated_crash = evaluate_issue("/tmp/r", "postil", crash, Vec::new(), &[]);
        assert_eq!(evaluated_crash.priority, Priority::P0);
        assert_eq!(evaluated_crash.recommended_lane, Lane::Hard);

        let mut bug = sample_issue(
            80,
            "kill_group(0) kills Postil's own process group",
            &["bug"],
        );
        bug.body = "Note in README: do not rename this helper; assert leader != 0.".to_owned();
        let evaluated_bug = evaluate_issue("/tmp/r", "postil", bug, Vec::new(), &[]);
        assert_eq!(evaluated_bug.priority, Priority::P1);
        assert_eq!(evaluated_bug.recommended_lane, Lane::Middle);
    }

    #[test]
    fn architectural_title_aligns_priority_reason_with_hard_lane() {
        let issue = sample_issue(91, "Refactor auth protocol handshake", &[]);
        let item = evaluate_issue("/tmp/r", "postil", issue, Vec::new(), &[]);
        assert_eq!(item.recommended_lane, Lane::Hard);
        assert!(item.priority_reason.contains("architectural/high-risk"));
        assert!(item.priority_score > 50);
    }

    #[test]
    fn contains_word_handles_multibyte_utf8_without_panicking() {
        assert!(!contains_word("aλb", "λ"));
        assert!(contains_word("aλb λ", "λ"));
        assert!(contains_word("café-bar", "café"));
    }

    #[test]
    fn inflected_severity_and_large_docs_pr_score_accurately() {
        let crashes = sample_issue(92, "App crashes when the workspace is empty", &[]);
        let eval_crashes = evaluate_issue("/tmp/r", "postil", crashes, Vec::new(), &[]);
        assert_eq!(eval_crashes.priority, Priority::P0);
        assert_eq!(eval_crashes.recommended_lane, Lane::Hard);

        let migrations = sample_issue(93, "Database migrations overhaul", &[]);
        let eval_migrations = evaluate_issue("/tmp/r", "postil", migrations, Vec::new(), &[]);
        assert_eq!(eval_migrations.recommended_lane, Lane::Hard);

        let large_docs_pr = GhPr {
            number: 94,
            title: "Massive docs reorganization".to_owned(),
            body: String::new(),
            url: "https://github.com/org/repo/pull/94".to_owned(),
            labels: vec!["docs".to_owned()],
            assignees: Vec::new(),
            author: "alice".to_owned(),
            head_ref: "docs/reorg".to_owned(),
            head_oid: "abc".to_owned(),
            base_ref: "main".to_owned(),
            is_draft: true,
            is_cross_repository: false,
            mergeable: "MERGEABLE".to_owned(),
            merge_state: String::new(),
            auto_merge: false,
            review_decision: String::new(),
            checks_state: "passing".to_owned(),
            checks: Vec::new(),
            additions: 1500,
            deletions: 800,
            changed_files: 40,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let eval_pr = evaluate_pr("/tmp/r", "postil", large_docs_pr, Vec::new(), &[]);
        assert_eq!(eval_pr.recommended_lane, Lane::Hard);
    }

    #[test]
    fn decision_signals_and_underspecified_issues_are_never_recommended_for_easy_lane() {
        let mut question_labeled =
            sample_issue(95, "Rename config field", &["chore", "needs-decision"]);
        question_labeled.body =
            "Rename the config key in settings.rs and update all callers.".to_owned();
        let eval_labeled = evaluate_issue("/tmp/r", "postil", question_labeled, Vec::new(), &[]);
        assert_eq!(eval_labeled.recommended_lane, Lane::Middle);

        let mut open_q = sample_issue(96, "Update settings default", &["good first issue"]);
        open_q.body =
            "Should we default to 10 minutes or 15 minutes for background sync?".to_owned();
        let eval_q = evaluate_issue("/tmp/r", "postil", open_q, Vec::new(), &[]);
        assert_eq!(eval_q.recommended_lane, Lane::Middle);

        let vague = sample_issue(97, "Clean up error messages", &["chore"]);
        let eval_vague = evaluate_issue("/tmp/r", "postil", vague, Vec::new(), &[]);
        assert_eq!(eval_vague.recommended_lane, Lane::Middle);

        let mut concrete = sample_issue(
            98,
            "Add missing CLI flag description",
            &["good first issue"],
        );
        concrete.body =
            "Document the `--json` flag in `src/cli.rs` help text and add a unit test.".to_owned();
        let eval_concrete = evaluate_issue("/tmp/r", "postil", concrete, Vec::new(), &[]);
        assert_eq!(eval_concrete.recommended_lane, Lane::Easy);

        // Component labels containing "design" (like area/design or design-system) must not
        // falsely count as open design decisions.
        let mut component_labeled = sample_issue(
            99,
            "Fix button padding token",
            &["good first issue", "area/design", "design-system"],
        );
        component_labeled.body =
            "Update `--btn-pad` from 6px to 8px in `ui/app.css` and update the snapshot test."
                .to_owned();
        let eval_comp = evaluate_issue("/tmp/r", "postil", component_labeled, Vec::new(), &[]);
        assert_eq!(eval_comp.recommended_lane, Lane::Easy);
    }
}
