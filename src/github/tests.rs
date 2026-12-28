//! Tests of what is read from `gh`'s output and of a review's body and comments, then of each
//! call against a fake `gh` ([`FakeGh`]).

use std::time::Instant;

use super::*;

#[test]
fn summarize_checks_handles_null_conclusion_and_startup_failure() {
    let running = serde_json::json!([
        { "conclusion": "SUCCESS", "status": "COMPLETED" },
        { "conclusion": null, "status": "IN_PROGRESS" }
    ]);
    assert_eq!(summarize_checks(Some(&running)), "pending");

    let empty_conclusion = serde_json::json!([
        { "conclusion": "", "status": "QUEUED" }
    ]);
    assert_eq!(summarize_checks(Some(&empty_conclusion)), "pending");

    let startup_fail = serde_json::json!([
        { "conclusion": "STARTUP_FAILURE", "status": "COMPLETED" }
    ]);
    assert_eq!(summarize_checks(Some(&startup_fail)), "failing");

    // A deployment waiting for approval, or a run only requested, has not passed.
    for status in ["WAITING", "REQUESTED", "SOMETHING_NEW"] {
        let waiting = serde_json::json!([
            { "conclusion": "SUCCESS", "status": "COMPLETED" },
            { "conclusion": "", "status": status }
        ]);
        assert_eq!(summarize_checks(Some(&waiting)), "pending", "{status}");
    }

    // A commit status (no `status` key) goes by its `state`.
    let statuses = serde_json::json!([{ "state": "PENDING" }, { "state": "SUCCESS" }]);
    assert_eq!(summarize_checks(Some(&statuses)), "pending");
    let passed = serde_json::json!([{ "state": "SUCCESS" }]);
    assert_eq!(summarize_checks(Some(&passed)), "passing");

    // A failure while another check runs is not settled yet; once it ends, it fails.
    let failed_early = serde_json::json!([
        { "conclusion": "FAILURE", "status": "COMPLETED" },
        { "conclusion": "", "status": "IN_PROGRESS" }
    ]);
    assert_eq!(summarize_checks(Some(&failed_early)), "pending");
    let failed = serde_json::json!([
        { "conclusion": "FAILURE", "status": "COMPLETED" },
        { "conclusion": "SUCCESS", "status": "COMPLETED" }
    ]);
    assert_eq!(summarize_checks(Some(&failed)), "failing");

    // Beside a check that waits on an approval only, a failure is a failure now.
    let failed_waiting = serde_json::json!([
        { "conclusion": "FAILURE", "status": "COMPLETED" },
        { "conclusion": "", "status": "WAITING" }
    ]);
    assert_eq!(summarize_checks(Some(&failed_waiting)), "failing");

    // A run cancelled, or one awaiting a maintainer's approval, fails nothing.
    for conclusion in ["CANCELLED", "ACTION_REQUIRED"] {
        let checks = serde_json::json!([
            { "conclusion": conclusion, "status": "COMPLETED" },
            { "conclusion": "SUCCESS", "status": "COMPLETED" }
        ]);
        assert_eq!(summarize_checks(Some(&checks)), "passing", "{conclusion}");

        let check = GhCheck {
            name: String::new(),
            status: "COMPLETED".to_owned(),
            conclusion: conclusion.to_owned(),
            details_url: String::new(),
            workflow_name: String::new(),
        };
        assert!(!check.is_failing(), "{conclusion}");
    }
}

#[test]
fn issue_url_and_number_parsing() {
    let output = "Creating issue in org/repo\n\nhttps://github.com/org/repo/issues/42\n";
    let url = issue_url(output).expect("extracts issue URL");
    assert_eq!(url, "https://github.com/org/repo/issues/42");
    assert_eq!(issue_number_from_url(&url), Some(42));

    assert_eq!(
        issue_number_from_url("https://github.com/org/repo/issues/107?ref=hub#top"),
        Some(107)
    );
    assert_eq!(issue_url("no url here"), None);
}

#[test]
fn a_comment_written_on_another_commit_is_folded_naming_it_and_one_left_out_is_told() {
    let diff = "--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n-a\n+b\n c\n";
    let on = |commit: Option<&str>, side, body: &str| PrReviewComment {
        path: "x.rs".to_owned(),
        line: 1,
        start_line: None,
        side,
        body: body.to_owned(),
        commit: commit.map(str::to_owned),
    };
    let comments = [
        on(Some("abc1234567"), PrCommentSide::Right, "here"),
        on(Some("0ld0000000"), PrCommentSide::Right, "first\n\nsecond"),
        on(None, PrCommentSide::Left, "saved before a commit was"),
        on(Some("0ld0000000"), PrCommentSide::Left, "removed"),
    ];
    let (inline, folded) = partition_comments(&comments, Some(diff), Some("abc1234567"));
    let bodies =
        |list: &[&PrReviewComment]| list.iter().map(|c| c.body.clone()).collect::<Vec<_>>();
    assert_eq!(bodies(&inline), ["here", "saved before a commit was"]);
    assert_eq!(bodies(&folded), ["first\n\nsecond", "removed"]);

    // With no commit to compare, every comment is placed by the diff alone.
    assert_eq!(partition_comments(&comments, Some(diff), None).0.len(), 4);

    // A range names its first line too; a start that is no start is left out.
    let ranged = |start| PrReviewComment {
        start_line: start,
        line: 5,
        ..on(None, PrCommentSide::Right, "r")
    };
    let lines: Vec<String> = [Some(3), Some(0), Some(5), Some(6), None]
        .into_iter()
        .map(|start| folded_line(&ranged(start), None, Naming::Others))
        .collect();
    assert_eq!(
        lines,
        [
            "- **`x.rs:3-5`**: r\n",
            "- **`x.rs:5`**: r\n",
            "- **`x.rs:5`**: r\n",
            "- **`x.rs:5`**: r\n",
            "- **`x.rs:5`**: r\n",
        ]
    );

    let (body, left) = append_folded_comments("S", &folded, Some("abc1234567"));
    assert_eq!(left, 0);
    assert_eq!(
        body,
        "S\n\n### Line comments\n- **`x.rs:1`** (on 0ld0000): first\n  \n  second\n\
             - **`x.rs:1, removed`** (on 0ld0000): removed\n"
    );

    // One written on the review's own commit names none.
    assert_eq!(
        folded_line(&comments[0], Some("abc1234567"), Naming::Others),
        "- **`x.rs:1`**: here\n"
    );

    // A body at its limit leaves the folded comments out, and says which.
    let long = "x".repeat(MAX_REVIEW_BODY);
    let (_, left) = append_folded_comments(&long, &folded, Some("abc1234567"));
    assert_eq!(left, 0, "room is kept for them");

    let many: Vec<PrReviewComment> = (0..40)
        .map(|n| {
            on(
                Some("0ld0000000"),
                PrCommentSide::Right,
                &"w".repeat(100 + n),
            )
        })
        .collect();
    let refs: Vec<&PrReviewComment> = many.iter().collect();
    let (_, left) = append_folded_comments(&long, &refs, Some("abc1234567"));
    assert!(left > 0 && left < 40, "{left}");
    assert_eq!(
        indexes_of(&many, &refs[refs.len() - left..]),
        (40 - left..40).collect::<Vec<_>>()
    );
}

#[test]
fn a_draft_s_commit_is_kept_with_it_and_never_sent_to_github() {
    let saved = r#"{"path":"x.rs","line":3,"side":"RIGHT","body":"c","commit":"abc"}"#;
    let comment: PrReviewComment = serde_json::from_str(saved).unwrap();
    assert_eq!(comment.commit.as_deref(), Some("abc"));
    assert_eq!(
        serde_json::to_value(&comment).unwrap()["commit"],
        "abc",
        "saved with the draft"
    );

    let review = PrReviewSubmission {
        number: 1,
        verdict: PrReviewVerdict::Comment,
        body: "b",
        comments: std::slice::from_ref(&comment),
        commit_id: None,
        diff: None,
    };
    let payload: Value =
        serde_json::from_str(&build_review_payload(&review, &[&comment], "b")).unwrap();
    assert_eq!(payload["comments"][0]["path"], "x.rs", "{payload}");
    assert!(payload["comments"][0].get("commit").is_none(), "{payload}");
}

#[test]
fn a_range_s_start_must_be_in_the_hunk_and_one_that_is_no_start_is_left_out() {
    let diff = "--- a/x.rs\n+++ b/x.rs\n@@ -10,2 +10,3 @@\n a\n+b\n c\n";
    let at = |start| PrReviewComment {
        path: "x.rs".to_owned(),
        line: 12,
        start_line: start,
        side: PrCommentSide::Right,
        body: "c".to_owned(),
        commit: None,
    };
    let comments = [
        at(Some(10)),
        at(Some(5)),
        at(Some(0)),
        at(Some(12)),
        at(Some(20)),
    ];
    let (inline, folded) = partition_comments(&comments, Some(diff), None);
    let starts = |list: &[&PrReviewComment]| list.iter().map(|c| c.start_line).collect::<Vec<_>>();
    // From 5, the range reaches past the hunk; 0, 12 and 20 do not start a range at all.
    assert_eq!(starts(&folded), [Some(5)]);
    assert_eq!(starts(&inline), [Some(10), Some(0), Some(12), Some(20)]);
}

#[test]
fn a_diff_s_paths_are_read_from_its_headers_whatever_folder_or_characters_they_hold() {
    let diff = "\
diff --git a/a/x.rs b/a/x.rs
--- a/a/x.rs
+++ b/a/x.rs
@@ -1 +1 @@
-x
+y
diff --git \"a/sp\\303\\251c \\\"q\\\".rs\" \"b/sp\\303\\251c \\\"q\\\".rs\"
--- \"a/sp\\303\\251c \\\"q\\\".rs\"
+++ \"b/sp\\303\\251c \\\"q\\\".rs\"
@@ -1 +1 @@
-x
+y
diff --git a/gone.rs b/gone.rs
--- a/b/gone.rs
+++ /dev/null
@@ -1 +0,0 @@
-x
";
    let index = diff_commentable_hunks(diff);
    let mut paths: Vec<&str> = index.keys().map(String::as_str).collect();
    paths.sort_unstable();
    assert_eq!(paths, ["a/x.rs", "b/gone.rs", "spéc \"q\".rs"]);

    let on = |path: &str, line, side| PrReviewComment {
        path: path.to_owned(),
        line,
        start_line: None,
        side,
        body: "c".to_owned(),
        commit: None,
    };
    let comments = [
        on("a/x.rs", 1, PrCommentSide::Right),
        on("./a/x.rs", 1, PrCommentSide::Right),
        on("x.rs", 1, PrCommentSide::Right),
        on("b/gone.rs", 1, PrCommentSide::Left),
    ];
    let (inline, folded) = partition_comments(&comments, Some(diff), None);
    assert_eq!(inline.len(), 3, "{inline:?}");
    assert_eq!(folded[0].path, "x.rs");

    assert_eq!(
        unquote_c_style(r#""\a\b\t\n\v\f\r\\\"""#).unwrap(),
        "\x07\x08\t\n\x0b\x0c\r\\\""
    );
    assert_eq!(unquote_c_style("plain"), None);
    assert_eq!(
        unquote_c_style(r#""cut\""#),
        None,
        "an escape with nothing after"
    );
    assert_eq!(
        unquote_c_style(r#""\40""#),
        None,
        "an octal escape takes three digits"
    );
    assert_eq!(unquote_c_style(r#""\777""#), None, "past a byte");
    assert_eq!(unquote_c_style(r#""\377""#), None, "not UTF-8");
    assert_eq!(diff_header_path("x.rs", "b/"), "x.rs", "--no-prefix");
}

#[test]
fn partition_comments_keeps_in_hunk_lines_and_folds_out_of_diff_comments() {
    let diff = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -10,5 +10,5 @@ fn demo() {
 let a = 1;
--- old sql comment
-let b = 2;
+let b = 3;
+let c = 4;
 let d = 5;
";

    let comments = vec![
        PrReviewComment {
            path: "src/lib.rs".to_owned(),
            line: 12,
            start_line: Some(11),
            side: PrCommentSide::Right,
            body: "Good range".to_owned(),
            commit: None,
        },
        PrReviewComment {
            path: "src/lib.rs".to_owned(),
            line: 12,
            start_line: None,
            side: PrCommentSide::Left,
            body: "Deleted line after -- comment".to_owned(),
            commit: None,
        },
        PrReviewComment {
            path: "src/lib.rs".to_owned(),
            line: 99,
            start_line: None,
            side: PrCommentSide::Right,
            body: "Outside hunk".to_owned(),
            commit: None,
        },
    ];
    let (inline, folded) = partition_comments(&comments, Some(diff), None);
    assert_eq!(inline.len(), 2);
    assert_eq!(folded.len(), 1);
    assert_eq!(folded[0].line, 99);

    let body = append_folded_comments("Overall LGTM", &folded, None).0;
    assert!(body.contains("Overall LGTM"));
    assert!(body.contains("### Line comments"));
    assert!(body.contains("`src/lib.rs:99`"));
}

/// GitHub refuses a review body past 65,536 characters, and the review with it: a long
/// summary is cut, and findings that do not fit are left out whole and counted.
#[test]
fn a_review_body_stays_under_github_s_limit() {
    let finding = |n: u64| PrReviewComment {
        path: "src/lib.rs".to_owned(),
        line: n,
        start_line: None,
        side: PrCommentSide::Right,
        body: "é".repeat(2_000),
        commit: None,
    };
    let findings: Vec<PrReviewComment> = (1..=40).map(finding).collect();
    let folded: Vec<&PrReviewComment> = findings.iter().collect();
    let body = append_folded_comments("Summary", &folded, None).0;
    let length = body.chars().count();
    assert!(length <= MAX_REVIEW_BODY, "{length}");
    assert!(body.starts_with("Summary\n\n### Line comments\n"));

    let kept = body.matches("- **`src/lib.rs:").count();
    assert!((25..40).contains(&kept), "{kept}");
    assert!(
        body.ends_with(&format!(
            "- ({} more comments did not fit in the review)\n",
            40 - kept
        )),
        "{}",
        &body[body.len() - 80..]
    );

    // A long summary, not cut, leaves room for fewer: 50,000 characters and 2,000 a finding.
    let summary = "s".repeat(50_000);
    let body = append_folded_comments(&summary, &folded, None).0;
    assert!(body.chars().count() <= MAX_REVIEW_BODY);
    assert_eq!(body.matches("- **`").count(), 4);
    assert!(body.ends_with("- (36 more comments did not fit in the review)\n"));

    // To the character: a finding that ends the body at the limit fits, one more does not.
    let sized = |body_length: usize| PrReviewComment {
        path: "src/lib.rs".to_owned(),
        line: 1,
        start_line: None,
        side: PrCommentSide::Right,
        body: "x".repeat(body_length),
        commit: None,
    };

    let fixed = "S\n\n### Line comments\n- **`src/lib.rs:1`**: \n".len();
    let exact = sized(MAX_REVIEW_BODY - fixed);
    let body = append_folded_comments("S", &[&exact], None).0;
    assert_eq!(body.chars().count(), MAX_REVIEW_BODY);
    assert!(!body.contains("did not fit"));

    let over = sized(MAX_REVIEW_BODY - fixed + 1);
    let body = append_folded_comments("S", &[&over], None).0;
    assert!(body.ends_with("- (1 more comment did not fit in the review)\n"));

    // Every finding that fits, and no note, when all do.
    let body = append_folded_comments("Summary", &folded[..3], None).0;
    assert_eq!(body.matches("- **`").count(), 3);
    assert!(!body.contains("did not fit"));

    let long = "x".repeat(MAX_REVIEW_BODY + 10);
    let body = append_folded_comments(&long, &folded[..1], None).0;
    assert!(body.chars().count() <= MAX_REVIEW_BODY);
    assert!(body.contains("the rest is cut"));
    assert!(
        body.ends_with("- (1 more comment did not fit in the review)\n"),
        "{body:.0}"
    );

    assert_eq!(append_folded_comments(" ok ", &[], None).0, "ok");
    assert_eq!(
        append_folded_comments(&long, &[], None).0.chars().count(),
        MAX_REVIEW_BODY - 1_000 + CUT_NOTE.len()
    );
}

#[test]
fn parse_checks_and_extract_actions_run_id() {
    let rollup = serde_json::json!([
        {
            "name": "clippy",
            "workflowName": "CI",
            "status": "COMPLETED",
            "conclusion": "FAILURE",
            "detailsUrl": "https://github.com/org/repo/actions/runs/987654321/job/123"
        },
        {
            "context": "deploy/preview",
            "state": "SUCCESS",
            "targetUrl": "https://preview.example.com"
        }
    ]);
    let checks = parse_checks(Some(&rollup));
    assert_eq!(checks.len(), 2);
    assert!(checks[0].is_failing());
    assert_eq!(
        extract_actions_run_id(&checks[0].details_url).as_deref(),
        Some("987654321")
    );

    assert!(!checks[1].is_failing());
    assert_eq!(extract_actions_run_id(&checks[1].details_url), None);
}

#[test]
fn parse_events_etag_handles_304_and_200_headers() {
    assert_eq!(
        parse_events_etag_response(
            "HTTP/2.0 304 Not Modified\r\nX-RateLimit-Remaining: 5000\r\n\r\n"
        ),
        EtagCheck::Unchanged
    );
    assert_eq!(
        parse_events_etag_response(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: W/\"abc123\"\r\n\r\n[]"
        ),
        EtagCheck::Changed(Some("W/\"abc123\"".to_owned()))
    );
    assert_eq!(parse_events_etag_response(""), EtagCheck::Changed(None));
}

#[test]
fn only_an_http_304_status_counts_as_not_modified() {
    assert!(says_not_modified("gh: HTTP 304"));
    assert!(says_not_modified(
        "gh: HTTP 304 (HTTP/2.0 304 Not Modified\nEtag: W/\"1\")"
    ));
    assert!(says_not_modified("HTTP/1.1 304 Not Modified"));

    assert!(!says_not_modified("gh: HTTP 502 (request id 3049A:12304)"));
    assert!(!says_not_modified("error connecting to api.github.com:304"));
    assert!(!says_not_modified("HTTP/2.0 200 OK (run 304)"));
}

/// `gh`'s side of these tests: a script that appends its arguments to `calls`, saves its
/// standard input to `stdin-<key>`, and answers from `out-<key>`, `err-<key>` and
/// `code-<key>`, where the key is its first two arguments with `/?=&` made `_`.
struct FakeGh(crate::testing::TempDir);

/// The search path the fake runs with: what its script calls.
fn search() -> &'static OsStr {
    OsStr::new("/usr/bin:/bin")
}

const FAKE_GH: &str = r#"#!/bin/sh
dir=$(dirname "$0")
printf '%s\n' "$*" >> "$dir/calls"
key=$(printf '%s-%s' "$1" "$2" | tr '/?=&' '____')
cat > "$dir/stdin-$key"
if [ -f "$dir/err-$key" ]; then cat "$dir/err-$key" >&2; fi
if [ -f "$dir/out-$key" ]; then cat "$dir/out-$key"; fi
if [ "$key" = pr-merge ]; then echo MERGED > "$dir/out-pr-view"; fi
exit "$(cat "$dir/code-$key" 2>/dev/null || echo 0)"
"#;

impl FakeGh {
    fn new(name: &str) -> Self {
        use std::os::unix::fs::PermissionsExt as _;

        let dir = crate::testing::TempDir::new(name);
        let program = dir.path().join("gh");
        std::fs::write(&program, FAKE_GH).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

        Self(dir)
    }

    fn program(&self) -> std::path::PathBuf {
        self.0.path().join("gh")
    }

    fn dir(&self) -> &Path {
        self.0.path()
    }

    /// Answers the call keyed `key` with `out` on stdout, `err` on stderr, and `code`.
    fn answer(&self, key: &str, out: &str, err: &str, code: i32) {
        let file = |kind: &str| self.0.path().join(format!("{kind}-{key}"));
        std::fs::write(file("out"), out).unwrap();
        std::fs::write(file("err"), err).unwrap();
        std::fs::write(file("code"), code.to_string()).unwrap();
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.0.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn stdin(&self, key: &str) -> String {
        std::fs::read_to_string(self.0.path().join(format!("stdin-{key}"))).unwrap()
    }
}

#[test]
fn create_opens_a_draft_and_returns_the_pull_request_url() {
    let gh = FakeGh::new("gh-create");
    gh.answer(
        "pr-create",
        "Creating pull request\nhttps://github.com/o/r/pull/7\nhttps://docs.github.com/x\n",
        "",
        0,
    );

    let new = NewPullRequest {
        base: "trunk",
        head: "-feature",
        title: "--title-like",
        body: "the body\n",
    };
    let url = create(&gh.program(), gh.dir(), search(), &new).unwrap();
    assert_eq!(url, "https://github.com/o/r/pull/7");
    assert_eq!(
        gh.calls(),
        ["pr create --draft --base trunk --head -feature --title --title-like --body-file -"]
    );
    assert_eq!(gh.stdin("pr-create"), "the body\n");

    // One that exists already is the one: gh names it on stderr.
    gh.answer(
        "pr-create",
        "",
        "a pull request for branch \"x\" already exists:\nhttps://github.com/o/r/pull/3\n",
        1,
    );
    let url = create(&gh.program(), gh.dir(), search(), &new).unwrap();
    assert_eq!(url, "https://github.com/o/r/pull/3");

    gh.answer("pr-create", "done, no link\n", "", 0);
    let error = create(&gh.program(), gh.dir(), search(), &new).unwrap_err();
    assert!(error.to_string().contains("no pull request URL"), "{error}");

    gh.answer("pr-create", "", "gh: not logged in\n", 1);
    let error = create(&gh.program(), gh.dir(), search(), &new).unwrap_err();
    assert!(error.to_string().contains("not logged in"), "{error}");
}

#[test]
fn state_reads_json_or_a_bare_word_and_refuses_one_it_does_not_know() {
    let gh = FakeGh::new("gh-state");
    let url = "https://github.com/o/r/pull/7";
    gh.answer("repo-view", "https://github.com/o/r\n", "", 0);

    // A hand-edited record is not followed to another repository, nor read as a flag.
    for other in ["https://github.com/o/other/pull/7", "--repo=o/other"] {
        let refused = state(&gh.program(), gh.dir(), search(), other);
        assert!(matches!(refused, Err(Error::BadRequest(_))), "{refused:?}");
    }

    let merged = r#"{"state":"MERGED","isDraft":false,"headRefOid":"abc"}"#;
    gh.answer("pr-view", merged, "", 0);
    let read = state(&gh.program(), gh.dir(), search(), url).unwrap();
    assert_eq!(
        (read.state, read.is_draft, read.head.as_deref()),
        (PullState::Merged, Some(false), Some("abc"))
    );

    gh.answer("pr-view", "CLOSED\n", "", 0);
    let read = state(&gh.program(), gh.dir(), search(), url).unwrap();
    assert_eq!((read.state, read.is_draft), (PullState::Closed, None));

    gh.answer("pr-view", "REOPENED\n", "", 0);
    assert!(state(&gh.program(), gh.dir(), search(), url).is_err());

    gh.answer("pr-view", "{not json", "", 0);
    assert!(state(&gh.program(), gh.dir(), search(), url).is_err());

    assert!(
        !gh.calls()
            .iter()
            .any(|call| call.starts_with("pr") && call.contains("other")),
        "{:?}",
        gh.calls()
    );
    assert!(
        gh.calls()
            .contains(&"pr view 7 --json state,isDraft,headRefOid".to_owned())
    );
}

#[test]
fn create_issue_hydrates_from_view_and_falls_back_to_what_was_sent() {
    let gh = FakeGh::new("gh-issue");
    gh.answer("issue-create", "https://github.com/o/r/issues/42\n", "", 0);
    gh.answer(
        "issue-view",
        r#"{"number":42,"title":"T","body":"B","url":"https://github.com/o/r/issues/42",
                "labels":[{"name":"bug"}],"assignees":[{"login":"ann"}],
                "author":{"login":"bo"},"createdAt":"c","updatedAt":"u"}"#,
        "",
        0,
    );

    let labels = vec![" bug ".to_owned(), "  ".to_owned()];
    let new = NewIssue {
        title: "T",
        body: "B",
        labels: &labels,
    };
    let issue = create_issue(&gh.program(), gh.dir(), search(), &new).unwrap();
    assert_eq!((issue.number, issue.author.as_str()), (42, "bo"));
    assert_eq!(issue.assignees, ["ann"]);
    assert_eq!(
        gh.calls()[0],
        "issue create --title T --body-file - --label bug"
    );

    gh.answer("issue-view", "", "gh: HTTP 502\n", 1);
    let issue = create_issue(&gh.program(), gh.dir(), search(), &new).unwrap();
    assert_eq!(
        (issue.number, issue.labels.as_slice()),
        (42, ["bug".to_owned()].as_slice())
    );
    assert_eq!(issue.author, "");

    gh.answer("issue-create", "https://github.com/o/r/issues/x\n", "", 0);
    assert!(create_issue(&gh.program(), gh.dir(), search(), &new).is_err());
}

#[test]
fn create_repo_is_private_unless_public_and_refuses_what_gh_would_read_otherwise() {
    let gh = FakeGh::new("gh-create-repo");
    gh.answer("repo-create", "https://github.com/me/tool\n", "", 0);
    let create =
        |name, public| create_repo(&gh.program(), gh.dir(), search(), &NewRepo { name, public });

    let url = create("tool", false).unwrap();
    assert_eq!(url.as_deref(), Some("https://github.com/me/tool"));
    create("org/tool.rs", true).unwrap();

    for name in ["", "--public", "org/-x", "a/b/c", "my tool", "org/", ".."] {
        assert!(
            matches!(create(name, false), Err(Error::BadRequest(_))),
            "{name:?}"
        );
    }
    assert_eq!(
        gh.calls(),
        [
            "repo create tool --private --source . --remote origin",
            "repo create org/tool.rs --public --source . --remote origin",
        ]
    );
}

#[test]
fn a_repo_create_out_of_time_says_the_repository_may_be_there() {
    let said = |message: &str| {
        let error = Error::GitHub {
            command: "gh repo create".to_owned(),
            message: message.to_owned(),
        };
        maybe_made(error, "tool").to_string()
    };

    assert!(said("timed out after 45 s").contains("may have made tool"));
    assert!(!said("name already exists").contains("may have made"));
}

#[test]
fn close_issue_passes_reason_flag() {
    let gh = FakeGh::new("gh-close-issue");
    gh.answer("issue-close", "", "", 0);
    close_issue(
        &gh.program(),
        gh.dir(),
        search(),
        42,
        IssueCloseReason::Completed,
    )
    .unwrap();
    close_issue(
        &gh.program(),
        gh.dir(),
        search(),
        43,
        IssueCloseReason::NotPlanned,
    )
    .unwrap();
    assert_eq!(
        gh.calls(),
        vec![
            "issue close 42 --reason completed",
            "issue close 43 --reason not planned",
        ]
    );
}

#[test]
fn list_prs_reads_checks_and_list_issues_refuses_what_is_not_json() {
    let gh = FakeGh::new("gh-lists");
    gh.answer(
        "pr-list",
        r#"[{"number":5,"title":"P","url":"u","headRefName":"h","headRefOid":"abc",
                 "isDraft":true,"additions":3,
                 "statusCheckRollup":[
                   {"name":"build","status":"COMPLETED","conclusion":"SUCCESS"},
                   {"context":"lint","state":"PENDING","targetUrl":"t"}]},
                {"title":"no number"}]"#,
        "",
        0,
    );
    let prs = list_prs(&gh.program(), gh.dir(), search()).unwrap();
    assert_eq!(prs.len(), 1);
    assert_eq!(
        (
            prs[0].checks_state.as_str(),
            prs[0].is_draft,
            prs[0].additions
        ),
        ("pending", true, 3)
    );
    assert_eq!(prs[0].checks[1].name, "lint");
    assert_eq!(prs[0].checks[1].details_url, "t");

    gh.answer("issue-list", "<html>", "", 0);
    let error = list_issues(&gh.program(), gh.dir(), search()).unwrap_err();
    assert!(error.to_string().contains("invalid JSON"), "{error}");

    gh.answer("issue-list", "[]", "", 0);
    let none = list_issues(&gh.program(), gh.dir(), search()).unwrap();
    assert_eq!(none, []);
}

#[test]
fn a_pull_request_of_a_renamed_repository_is_still_its_own() {
    let gh = FakeGh::new("gh-renamed");
    gh.answer("repo-view", "https://github.com/o/r\n", "", 0);

    // A pull request opened before its repository was renamed or moved still names the
    // old repository; GitHub's answer for the old name is what decides.
    gh.answer("api-repos_old_r", "https://github.com/o/r\n", "", 0);
    gh.answer(
        "api-repos_o_elsewhere",
        "https://github.com/o/other\n",
        "",
        0,
    );
    gh.answer("pr-view", "OPEN\n", "", 0);
    let moved = "https://github.com/old/r/pull/12";
    pr_merge(
        &gh.program(),
        gh.dir(),
        search(),
        &PrMerge {
            url: moved,
            method: MergeMethod::Rebase,
            head: Some(" "),
        },
    )
    .unwrap();

    // A blank head is no head to match.
    assert!(
        gh.calls().iter().any(|call| call.ends_with("--rebase")),
        "{:?}",
        gh.calls()
    );
    assert!(
        gh.calls()
            .contains(&"api repos/old/r --hostname github.com --jq .html_url".to_owned())
    );

    // An answer that is not a repository's address is no answer.
    for answer in [
        "https://github.com/o/r/x\n",
        "https://github.com//r\n",
        "https://github.com/o/\n",
    ] {
        gh.answer("api-repos_old_r", answer, "", 0);
        let refused = pr_merge(
            &gh.program(),
            gh.dir(),
            search(),
            &PrMerge {
                url: moved,
                method: MergeMethod::Rebase,
                head: None,
            },
        );
        assert!(
            matches!(refused, Err(Error::BadRequest(_))),
            "{answer}: {refused:?}"
        );
    }

    let other = "https://github.com/o/elsewhere/pull/12";
    let refused = pr_merge(
        &gh.program(),
        gh.dir(),
        search(),
        &PrMerge {
            url: other,
            method: MergeMethod::Rebase,
            head: None,
        },
    );
    assert!(matches!(refused, Err(Error::BadRequest(_))), "{refused:?}");

    // A name that could be read as a flag or a path is never asked about.
    let calls = gh.calls().len();
    let odd = "https://github.com/-x/r/pull/12";
    let refused = pr_merge(
        &gh.program(),
        gh.dir(),
        search(),
        &PrMerge {
            url: odd,
            method: MergeMethod::Rebase,
            head: None,
        },
    );
    assert!(matches!(refused, Err(Error::BadRequest(_))), "{refused:?}");
    assert_eq!(gh.calls().len(), calls + 1, "only the repository view ran");
}

/// A merge closes the pull request in the same second or just after; one closed before was not
/// open when it was merged.
#[test]
fn landing_tells_a_merge_into_the_default_branch_and_one_of_a_closed_pull_request() {
    let gh = FakeGh::new("gh-landing");
    let read = |view: &str| {
        gh.answer("pr-view", view, "", 0);
        gh.answer("repo-view", "trunk\n", "", 0);
        let landed = merge_landing(&gh.program(), gh.dir(), search(), "12");

        (landed.closes_issues, landed.was_closed)
    };
    let at = "2026-12-25T15:09:37Z";
    assert_eq!(read(&format!("trunk\t{at}\t{at}\n")), (true, false));
    assert_eq!(
        read(&format!("release\t2026-12-25T15:09:38Z\t{at}\n")),
        (false, false)
    );
    assert_eq!(
        read(&format!("trunk\t2026-12-25T15:09:28Z\t{at}\n")),
        (true, true)
    );
    assert_eq!(read("trunk\t\t\n"), (true, false));

    gh.answer("pr-view", "", "gone", 1);
    let landed = merge_landing(&gh.program(), gh.dir(), search(), "12");
    assert_eq!(landed, MergeLanding::default());
}

#[test]
fn ready_merge_and_checks_take_only_a_number_or_a_pull_request_url() {
    let gh = FakeGh::new("gh-targets");
    for bad in [
        "-R",
        "--admin",
        "0",
        "abc",
        "https://github.com/o/r/issues/1",
        "",
    ] {
        assert!(
            matches!(
                pr_ready(&gh.program(), gh.dir(), search(), bad),
                Err(Error::BadRequest(_))
            ),
            "{bad:?}"
        );
    }

    assert!(gh.calls().is_empty(), "nothing reached gh");
    pr_ready(&gh.program(), gh.dir(), search(), " 12 ").unwrap();

    gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
    // Another repository's pull request, or a URL that names none, is refused.
    for other in [
        "https://github.com/o/other/pull/12",
        "https://ghe.example.com/o/r/pull/12",
        "https://github.com/o/r/pull/x",
        "https://github.com/o/r/pull/0",
    ] {
        let refused = pr_merge(
            &gh.program(),
            gh.dir(),
            search(),
            &PrMerge {
                url: other,
                method: MergeMethod::Rebase,
                head: None,
            },
        );
        assert!(
            matches!(refused, Err(Error::BadRequest(_))),
            "{other}: {refused:?}"
        );
    }

    gh.answer("pr-view", "OPEN\n", "", 0);
    let url = "https://github.com/O/R/pull/12/files";
    pr_merge(
        &gh.program(),
        gh.dir(),
        search(),
        &PrMerge {
            url,
            method: MergeMethod::Rebase,
            head: Some("abc123"),
        },
    )
    .unwrap();
    assert!(
        gh.calls()
            .iter()
            .any(|call| call.ends_with("--rebase --match-head-commit abc123")),
        "{:?}",
        gh.calls()
    );

    gh.answer(
        "pr-view",
        r#"{"statusCheckRollup":[{"name":"ci","conclusion":"FAILURE",
                "detailsUrl":"https://github.com/o/r/actions/runs/99/job/1"}]}"#,
        "",
        0,
    );
    let checks = pr_checks(&gh.program(), gh.dir(), search(), "12").unwrap();
    assert!(checks[0].is_failing());
    assert_eq!(
        extract_actions_run_id(&checks[0].details_url).as_deref(),
        Some("99")
    );

    assert_eq!(
        gh.calls(),
        [
            "pr ready 12",
            // Asked of the two that name a repository, and of the one taken; another
            // repository on the same host is asked about in case it was renamed.
            "repo view --json url --jq .url",
            "api repos/o/other --hostname github.com --jq .html_url",
            "repo view --json url --jq .url",
            "repo view --json url --jq .url",
            "pr view 12 --json state --jq .state",
            "pr merge 12 --rebase --match-head-commit abc123",
            "pr view 12 --json state --jq .state",
            "pr view 12 --json statusCheckRollup",
        ]
    );
}

#[test]
fn run_failed_log_keeps_the_tail_on_a_character_boundary() {
    let gh = FakeGh::new("gh-log");
    let most = MAX_CHECK_LOG_BYTES;
    let read = |run: &str| run_failed_log(&gh.program(), gh.dir(), search(), run, most);
    assert!(matches!(read("12a"), Err(Error::BadRequest(_))));

    gh.answer("run-view", "short log\n", "", 0);
    assert_eq!(read("7").unwrap(), "short log\n");

    let long = format!("{}the error at the end\n", "é".repeat(most));
    gh.answer("run-view", &long, "", 0);
    let log = read("7").unwrap();
    assert!(log.starts_with(ci_log::CUT), "{}", &log[..40]);
    assert!(log.ends_with("the error at the end\n"));
    assert!(log.len() <= most);

    // Past what any `gh` output may hold, the end is still there.
    let size = MAX_GH_OUTPUT * 2 + 7;
    let huge = format!("{}the error at the end\n", "a".repeat(size));
    gh.answer("run-view", &huge, "", 0);
    let log = read("7").unwrap();
    assert!(log.starts_with(ci_log::CUT));
    assert!(log.ends_with("aaathe error at the end\n"));

    // The rest of a line it was cut in is not taken for a line of another job.
    let line = "build\tstep\t2026-12-26T08:03:13.9313190Z noise\n";
    gh.answer("run-view", &line.repeat(size / line.len()), "", 0);
    assert!(!read("7").unwrap().contains("=="));
}

#[test]
fn a_check_s_address_names_its_job() {
    let job = |url: &str| extract_actions_job_id(url);
    assert_eq!(
        job("https://github.com/o/r/actions/runs/1/job/23?pr=4"),
        Some(23)
    );
    assert_eq!(job("https://github.com/o/r/actions/runs/1"), None);
    assert_eq!(job("https://ci.example.com/job/23"), None);
}

#[test]
fn a_pipe_held_open_after_gh_exits_does_not_turn_its_answer_into_a_timeout() {
    use std::os::unix::fs::PermissionsExt as _;

    // A `gh` that leaves a process running with its standard output and error: the pipes
    // do not end when it exits, as when another process inherited them.
    let dir = crate::testing::TempDir::new("gh-held-pipe");
    let program = dir.path().join("gh");
    std::fs::write(&program, "#!/bin/sh\nsleep 20 &\necho said\nexit \"$1\"\n").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

    let started = Instant::now();
    let said = run(&program, dir.path(), search(), &["0", "x"], None).unwrap();
    assert_eq!(said, "said\n");

    let error = run(&program, dir.path(), search(), &["3", "x"], None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("said"), "{error}");
    assert!(
        started.elapsed() < GH_TIMEOUT / 2,
        "answered after the grace, not the timeout: {:?}",
        started.elapsed()
    );
}

#[test]
fn a_label_is_one_field_of_csv_as_gh_reads_it() {
    assert_eq!(csv_field("bug"), "bug");
    assert_eq!(csv_field("needs triage, ui"), "\"needs triage, ui\"");
    assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
}

#[test]
fn run_reports_gh_s_words_and_refuses_output_past_its_limit() {
    let gh = FakeGh::new("gh-run");
    gh.answer("api-user", "", "", 3);
    let error = run(&gh.program(), gh.dir(), search(), &["api", "user"], None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("exited with status"), "{error}");

    gh.answer("api-user", "out words", "err words", 1);
    let error = run(&gh.program(), gh.dir(), search(), &["api", "user"], None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("err words (out words)"), "{error}");

    // Pages of JSON before a failure are no message: only their end is kept.
    let pages = format!("{}the end", "[{}],".repeat(4000));
    gh.answer("api-user", &pages, "HTTP 502", 1);
    let error = run(&gh.program(), gh.dir(), search(), &["api", "user"], None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("HTTP 502 (…"), "{error}");
    assert!(error.ends_with("the end)"), "{error}");
    assert!(
        (4096..4096 + 200).contains(&error.len()),
        "the last 4 KiB: {}",
        error.len()
    );

    assert_eq!(
        current_user(&gh.program(), gh.dir(), search(), "h.io"),
        None
    );
    gh.answer("api-user", "two words\n", "", 0);
    assert_eq!(
        current_user(&gh.program(), gh.dir(), search(), "h.io"),
        None
    );
    gh.answer("api-user", "octocat\n", "", 0);
    assert_eq!(
        current_user(&gh.program(), gh.dir(), search(), "h.io").as_deref(),
        Some("octocat")
    );

    assert_eq!(
        gh.calls().last().unwrap(),
        "api user --hostname h.io --jq .login"
    );

    let size = MAX_GH_OUTPUT + 1;
    gh.answer("api-user", &"a".repeat(size), "", 0);
    let error = run(&gh.program(), gh.dir(), search(), &["api", "user"], None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("more than 16 MiB"), "{error}");

    // Failing as well, it says why, and not with all it printed.
    gh.answer("api-user", &"a".repeat(size), "HTTP 502", 1);
    let error = run(&gh.program(), gh.dir(), search(), &["api", "user"], None)
        .unwrap_err()
        .to_string();
    assert!(error.contains("HTTP 502"), "{error}");
    assert!(error.len() < 200, "{}", error.len());

    let missing = gh.dir().join("no-such-gh");
    assert!(run(&missing, gh.dir(), search(), &["api"], None).is_err());
}

#[test]
fn the_events_check_sends_the_etag_and_reads_a_304_from_either_stream() {
    let gh = FakeGh::new("gh-etag");
    let key = "api--i";
    gh.answer(key, "HTTP/2.0 200 OK\nEtag: W/\"2\"\n\n[]", "", 0);
    let check = |etag| check_repo_events_etag(&gh.program(), gh.dir(), search(), "h.io", etag);
    assert_eq!(check(None), EtagCheck::Changed(Some("W/\"2\"".to_owned())));

    gh.answer(key, "HTTP/2.0 304 Not Modified\n\n", "gh: HTTP 304\n", 1);
    assert_eq!(check(Some("W/\"2\"")), EtagCheck::Unchanged);

    gh.answer(key, "", "gh: HTTP 502 (id 304)\n", 1);
    assert_eq!(check(Some(" ")), EtagCheck::Changed(None));

    let call = "api -i repos/{owner}/{repo}/events?per_page=1 --hostname h.io";
    assert_eq!(
        gh.calls(),
        [
            call.to_owned(),
            format!("{call} -H If-None-Match: W/\"2\""),
            call.to_owned(),
        ]
    );
}

fn comment(path: &str, line: u64, body: &str) -> PrReviewComment {
    PrReviewComment {
        path: path.to_owned(),
        line,
        start_line: None,
        side: PrCommentSide::Right,
        body: body.to_owned(),
        commit: None,
    }
}

const ONE_HUNK: &str = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,3 @@\n a\n+b\n c\n";

#[test]
fn a_review_posts_inline_what_the_diff_holds_and_folds_the_rest() {
    let gh = FakeGh::new("gh-review");
    gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
    gh.answer("api-repos_o_r_pulls_9_reviews", "{}", "", 0);

    let comments = [
        comment("src/a.rs", 2, "inline"),
        comment("src/a.rs", 40, "far"),
    ];
    let review = PrReviewSubmission {
        number: 9,
        verdict: PrReviewVerdict::RequestChanges,
        body: "Summary",
        comments: &comments,
        commit_id: Some("abc"),
        diff: Some(ONE_HUNK),
    };
    let outcome = submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
    assert_eq!(
        outcome,
        PrReviewOutcome {
            inline_posted: 1,
            folded_into_body: 1,
            left_out: Vec::new(),
            not_recorded: None,
            effective_verdict: None,
        }
    );

    let sent: Value = serde_json::from_str(&gh.stdin("api-repos_o_r_pulls_9_reviews")).unwrap();
    assert_eq!(sent["event"], "REQUEST_CHANGES");
    assert_eq!(sent["commit_id"], "abc");
    assert_eq!(sent["comments"].as_array().unwrap().len(), 1);
    assert!(sent["body"].as_str().unwrap().contains("far"));

    // A comment with nothing to say beyond its inline ones still carries a body, which
    // GitHub requires of it.
    let only_inline = [comment("src/a.rs", 2, "inline")];
    let bare = PrReviewSubmission {
        verdict: PrReviewVerdict::Comment,
        body: " ",
        comments: &only_inline,
        ..review
    };
    submit_pr_review(&gh.program(), gh.dir(), search(), &bare).unwrap();
    let sent: Value = serde_json::from_str(&gh.stdin("api-repos_o_r_pulls_9_reviews")).unwrap();
    assert_eq!(sent["body"], "Reviewed via Postil.");

    // GitHub refuses an inline line: everything goes into the body instead.
    gh.answer(
        "api-repos_o_r_pulls_9_reviews",
        "",
        "gh: Unprocessable Entity (HTTP 422)\n",
        1,
    );
    let outcome = submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
    assert_eq!(outcome.folded_into_body, 2);

    let body = gh.stdin("pr-review");
    assert!(body.contains("inline") && body.contains("far"), "{body}");
    // Posted on the head, which may have moved: each line names the commit it is on.
    assert!(body.contains("`src/a.rs:2`** (on abc): inline"), "{body}");
    assert!(
        gh.calls()
            .last()
            .unwrap()
            .starts_with("pr review 9 --request-changes")
    );

    // Any other failure is the engineer's to see.
    gh.answer("api-repos_o_r_pulls_9_reviews", "", "gh: HTTP 500\n", 1);
    assert!(submit_pr_review(&gh.program(), gh.dir(), search(), &review).is_err());

    let bad = [comment("src/a.rs", 0, "x")];
    let review = PrReviewSubmission {
        comments: &bad,
        ..review
    };
    assert!(matches!(
        submit_pr_review(&gh.program(), gh.dir(), search(), &review),
        Err(Error::BadRequest(_))
    ));
}

#[test]
fn own_pr_verdict_rejection_retries_as_comment_preserving_inline_comments() {
    let dir = crate::testing::TempDir::new("gh-own-pr-review");
    let program = dir.path().join("gh");
    let script = r#"#!/bin/sh
dir=$(dirname "$0")
printf '%s\n' "$*" >> "$dir/calls"
if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf 'https://github.com/o/r\n'
  exit 0
fi
if [ "$1" = "api" ] && [ "$2" = "repos/o/r/pulls/9/reviews" ]; then
  body=$(cat)
  printf '%s' "$body" > "$dir/last-api-body"
  case "$body" in
    *'"event":"REQUEST_CHANGES"'*|*'"event":"APPROVE"'*)
      printf 'gh: Review Can not request changes on your own pull request (HTTP 422)\n' >&2
      exit 1
      ;;
  esac
  printf '{}\n'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "review" ]; then
  body=$(cat)
  printf '%s' "$body" > "$dir/last-cli-body"
  case " $* " in
    *" --approve "*|*" --request-changes "*)
      printf 'failed to create review: GraphQL: Can not approve your own pull request (addPullRequestReview)\n' >&2
      exit 1
      ;;
  esac
  exit 0
fi
printf '[]\n'
exit 0
"#;
    std::fs::write(&program, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // 1. Inline REQUEST_CHANGES on own PR retries as COMMENT and keeps inline placement.
    let comments = [comment("src/a.rs", 2, "inline")];
    let inline_review = PrReviewSubmission {
        number: 9,
        verdict: PrReviewVerdict::RequestChanges,
        body: "Summary",
        comments: &comments,
        commit_id: Some("abc"),
        diff: Some(ONE_HUNK),
    };
    let outcome = submit_pr_review(&program, dir.path(), search(), &inline_review).unwrap();
    assert_eq!(outcome.inline_posted, 1);
    assert_eq!(outcome.folded_into_body, 0);
    assert_eq!(outcome.effective_verdict, Some(PrReviewVerdict::Comment));

    let sent: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.path().join("last-api-body")).unwrap())
            .unwrap();
    assert_eq!(sent["event"], "COMMENT");
    assert_eq!(sent["comments"].as_array().unwrap().len(), 1);

    // 2. Body-only APPROVE on own PR retries with `--comment` and records Comment verdict.
    let approve_only = PrReviewSubmission {
        number: 9,
        verdict: PrReviewVerdict::Approve,
        body: "",
        comments: &[],
        commit_id: Some("abc"),
        diff: Some(ONE_HUNK),
    };
    let outcome = submit_pr_review(&program, dir.path(), search(), &approve_only).unwrap();
    assert_eq!(outcome.inline_posted, 0);
    assert_eq!(outcome.effective_verdict, Some(PrReviewVerdict::Comment));

    let cli_body = std::fs::read_to_string(dir.path().join("last-cli-body")).unwrap();
    assert_eq!(cli_body, "Reviewed via Postil.");
}

#[test]
fn own_pr_inline_downgrade_folds_into_body_on_inline_422() {
    let dir = crate::testing::TempDir::new("gh-own-pr-inline-422");
    let program = dir.path().join("gh");
    let script = r#"#!/bin/sh
dir=$(dirname "$0")
if [ "$1" = "repo" ] && [ "$2" = "view" ]; then
  printf 'https://github.com/o/r\n'
  exit 0
fi
if [ "$1" = "api" ] && [ "$2" = "repos/o/r/pulls/9/reviews" ]; then
  body=$(cat)
  case "$body" in
    *'"event":"REQUEST_CHANGES"'*)
      printf 'gh: Review Can not request changes on your own pull request (HTTP 422)\n' >&2
      exit 1
      ;;
  esac
  printf 'gh: Unprocessable Entity (HTTP 422)\n' >&2
  exit 1
fi
if [ "$1" = "pr" ] && [ "$2" = "review" ]; then
  printf '%s\n' "$*" > "$dir/last-cli-args"
  cat > "$dir/last-cli-body"
  exit 0
fi
printf '[]\n'
exit 0
"#;
    std::fs::write(&program, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let comments = [comment("src/a.rs", 2, "inline")];
    let inline_review = PrReviewSubmission {
        number: 9,
        verdict: PrReviewVerdict::RequestChanges,
        body: "Summary",
        comments: &comments,
        commit_id: Some("abc"),
        diff: Some(ONE_HUNK),
    };
    let outcome = submit_pr_review(&program, dir.path(), search(), &inline_review).unwrap();
    assert_eq!(outcome.inline_posted, 0);
    assert_eq!(outcome.folded_into_body, 1);
    assert_eq!(outcome.effective_verdict, Some(PrReviewVerdict::Comment));

    let cli_args = std::fs::read_to_string(dir.path().join("last-cli-args")).unwrap();
    assert!(cli_args.contains("--comment"), "{cli_args}");
}

#[test]
fn the_engineers_own_review_is_of_the_commit_they_read_and_never_of_another() {
    let gh = FakeGh::new("gh-own-review");
    gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
    gh.answer("api---paginate", "[]", "", 0);
    let post = |verdict, body: &str| {
        let review = PrReviewSubmission {
            number: 9,
            verdict,
            body,
            comments: &[],
            commit_id: Some("abc"),
            diff: None,
        };

        post_own_review(&gh.program(), gh.dir(), search(), &review)
    };

    post(PrReviewVerdict::Approve, " ").unwrap();
    let sent: serde_json::Value =
        serde_json::from_str(&gh.stdin("api-repos_o_r_pulls_9_reviews")).unwrap();
    assert_eq!(
        sent,
        serde_json::json!({
            "event": "APPROVE", "body": "", "comments": [], "commit_id": "abc",
        })
    );

    // GitHub knows the commit no more: nothing is posted on the one that took its place.
    let refused = "gh: Unprocessable Entity (HTTP 422)\n";
    gh.answer("api-repos_o_r_pulls_9_reviews", "", refused, 1);
    assert!(post(PrReviewVerdict::Approve, "Fine").is_err());
    assert!(gh.calls().iter().all(|call| !call.starts_with("pr review")));

    let posts = || {
        let calls = gh.calls();
        calls.iter().filter(|call| call.contains("POST")).count()
    };
    let before = posts();
    for verdict in [PrReviewVerdict::Comment, PrReviewVerdict::RequestChanges] {
        assert!(matches!(post(verdict, " \n"), Err(Error::BadRequest(_))));
    }
    let long = "x".repeat(MAX_REVIEW_BODY + 1);
    assert!(post(PrReviewVerdict::Approve, &long).is_err());
    assert_eq!(posts(), before);
}

#[test]
fn the_engineers_comments_on_lines_go_with_their_review_and_older_ones_into_its_words() {
    let gh = FakeGh::new("gh-own-review-lines");
    gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
    gh.answer("api---paginate", "[]", "", 0);
    let on = |commit: &str, line, side| PrReviewComment {
        side,
        commit: Some(commit.to_owned()),
        ..comment("src/a.rs", line, "Why?")
    };
    let comments = [
        on("abc", 4, PrCommentSide::Left),
        on("0123456789", 9, PrCommentSide::Right),
    ];
    let review = PrReviewSubmission {
        number: 9,
        verdict: PrReviewVerdict::Comment,
        body: "",
        comments: &comments,
        commit_id: Some("abc"),
        diff: None,
    };
    let sent = |review: &PrReviewSubmission<'_>| -> serde_json::Value {
        post_own_review(&gh.program(), gh.dir(), search(), review).unwrap();

        serde_json::from_str(&gh.stdin("api-repos_o_r_pulls_9_reviews")).unwrap()
    };

    let both = sent(&review);
    assert_eq!(
        both["comments"],
        serde_json::json!([{ "path": "src/a.rs", "line": 4, "side": "LEFT", "body": "Why?" }])
    );
    let words = both["body"].as_str().unwrap();
    assert!(
        words.contains("`src/a.rs:9`** (on 0123456): Why?"),
        "{words}"
    );

    // GitHub takes no comment without words of the whole, comments on lines or not.
    let inline = PrReviewSubmission {
        comments: &comments[..1],
        ..review
    };
    assert_eq!(sent(&inline)["body"], "Reviewed via Postil.");
}

#[test]
fn a_review_whose_body_has_no_room_tells_which_comments_were_left_out() {
    let gh = FakeGh::new("gh-review-left-out");
    gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
    gh.answer("api-repos_o_r_pulls_9_reviews", "{}", "", 0);

    let long = "x".repeat(MAX_REVIEW_BODY);
    // The first is on the diff; the 40 after it are not, and only some fit in the room
    // the cut body keeps.
    let comments: Vec<PrReviewComment> = std::iter::once(comment("src/a.rs", 2, "inline"))
        .chain((0..40).map(|n| comment("src/a.rs", 40 + n, &"w".repeat(100))))
        .collect();
    let review = PrReviewSubmission {
        number: 9,
        verdict: PrReviewVerdict::Comment,
        body: &long,
        comments: &comments,
        commit_id: Some("abc"),
        diff: Some(ONE_HUNK),
    };
    let posted = submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
    let left = posted.left_out.len();
    assert!(left > 0 && left < 40, "{posted:?}");
    assert_eq!(posted.inline_posted, 1);
    assert_eq!(posted.folded_into_body, 40 - left);
    assert_eq!(posted.left_out, (41 - left..41).collect::<Vec<_>>());

    // With none inline, the review is a body alone, and says the same.
    let folded_only = PrReviewSubmission {
        comments: &comments[1..],
        ..review
    };
    let posted = submit_pr_review(&gh.program(), gh.dir(), search(), &folded_only).unwrap();
    assert_eq!(posted.inline_posted, 0);
    assert_eq!(posted.folded_into_body, 40 - left);
    assert_eq!(posted.left_out, (40 - left..40).collect::<Vec<_>>());

    // GitHub refuses the inline one: all go in the body, as many as fit.
    gh.answer(
        "api-repos_o_r_pulls_9_reviews",
        "",
        "gh: Unprocessable Entity (HTTP 422)\n",
        1,
    );
    let posted = submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
    let left = posted.left_out.len();
    assert_eq!(posted.inline_posted, 0);
    assert_eq!(posted.folded_into_body, 41 - left);
    assert_eq!(posted.left_out, (41 - left..41).collect::<Vec<_>>());
}

#[test]
fn a_review_a_timed_out_post_left_is_only_a_new_one_with_its_author_verdict_and_body() {
    let gh = FakeGh::new("gh-review-landed");
    gh.answer("repo-view", "https://ghe.example.com/o/r\n", "", 0);
    gh.answer("api-user", "ann\n", "", 0);

    let old = r#"{"id":1,"user":{"login":"ann"},"state":"APPROVED","body":"LGTM"}"#;
    gh.answer("api---paginate", &format!("[{old}]"), "", 0);

    let landing = Landing::before(&gh.program(), gh.dir(), search(), None, 9).unwrap();
    assert_eq!(
        gh.calls(),
        [
            "repo view --json url --jq .url",
            "api --paginate repos/o/r/pulls/9/reviews?per_page=100 --hostname ghe.example.com"
        ]
    );

    let landed = |verdict, body: &str| landing.landed(verdict, body, Duration::ZERO);
    // The review that was there before is not the post's, however alike.
    assert!(!landed(PrReviewVerdict::Approve, "LGTM"));

    gh.answer(
        "api---paginate",
        &format!(
            r#"[{old},{{"id":2,"user":{{"login":"bob"}},"state":"APPROVED","body":"LGTM"}}]
                   [{{"id":3,"user":{{"login":"ann"}},"state":"COMMENTED","body":" LGTM\n"}}]"#
        ),
        "",
        0,
    );
    assert!(
        !landed(PrReviewVerdict::Approve, "LGTM"),
        "another's, or another verdict"
    );
    assert!(landed(PrReviewVerdict::Comment, "LGTM"));
    assert!(!landed(PrReviewVerdict::Comment, "Other"));

    // A post that timed out stands as posted only once its review is found.
    let timeout = || {
        Err(Error::GitHub {
            command: "gh".to_owned(),
            message: "timed out after 45 s".to_owned(),
        })
    };
    let comment = PrReviewVerdict::Comment;
    assert!(settle(timeout(), Some(&landing), comment, "LGTM").is_ok());
    assert!(settle(timeout(), Some(&landing), comment, "Other").is_err());
    assert!(settle(timeout(), None, comment, "LGTM").is_err());

    let refused = Err(Error::GitHub {
        command: "gh".to_owned(),
        message: "HTTP 502".to_owned(),
    });
    assert!(settle(refused, Some(&landing), comment, "LGTM").is_err());

    gh.answer("api---paginate", "", "gh: HTTP 502\n", 1);
    assert!(
        !landed(PrReviewVerdict::Comment, "LGTM"),
        "the reviews could not be read"
    );

    gh.answer("api---paginate", &format!("[{old}]"), "", 0);
    gh.answer("api-user", "", "", 1);
    assert!(
        !landed(PrReviewVerdict::Approve, "LGTM"),
        "who posts could not be read"
    );

    // What it needs, not read: no landing to check against. Who posts is not asked first.
    gh.answer("api---paginate", "", "gh: HTTP 502\n", 1);
    assert!(Landing::before(&gh.program(), gh.dir(), search(), None, 9).is_none());
    gh.answer("api---paginate", "[]", "", 0);
    assert!(Landing::before(&gh.program(), gh.dir(), search(), None, 9).is_some());
    gh.answer("repo-view", "", "", 1);
    assert!(Landing::before(&gh.program(), gh.dir(), search(), None, 9).is_none());

    assert!(timed_out(&Error::GitHub {
        command: "gh".to_owned(),
        message: format!("timed out after {} s", GH_TIMEOUT.as_secs()),
    }));
    assert!(!timed_out(&Error::GitHub {
        command: "gh".to_owned(),
        message: "HTTP 502: timed out after 10 s upstream".to_owned(),
    }));
}

#[test]
fn a_review_with_no_inline_comment_and_no_body_says_what_it_did() {
    let gh = FakeGh::new("gh-review-body");
    let review = PrReviewSubmission {
        number: 3,
        verdict: PrReviewVerdict::Approve,
        body: "  ",
        comments: &[],
        commit_id: None,
        diff: None,
    };
    let outcome = submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
    assert_eq!(outcome.inline_posted, 0);
    assert_eq!(gh.stdin("pr-review"), "Approved via Postil.");

    // With no repository to read the reviews of first, a post that times out fails as it is.
    // Only the post and the reviews' read are asserted: a machine under load can fail to start
    // the fake for the repository's read, which leaves it out of the calls the same way.
    let calls = gh.calls();
    assert_eq!(calls.last().unwrap(), "pr review 3 --approve --body-file -");
    assert!(
        calls.iter().all(|call| !call.starts_with("api")),
        "{calls:?}"
    );
}

#[test]
fn pr_detail_gathers_the_view_the_diff_and_every_page_of_comments() {
    let gh = FakeGh::new("gh-detail");
    gh.answer(
        "pr-view",
        r#"{"number":9,"title":"T","state":"OPEN","isDraft":true,"headRefOid":"abc",
                "comments":[{"body":"talk","author":{"login":"ann"},"authorAssociation":"MEMBER"},{"body":"  "}],
                "reviews":[{"id":"R1","body":"looks off","submittedAt":"s"}],
                "statusCheckRollup":[]}"#,
        "",
        0,
    );
    gh.answer("pr-diff", ONE_HUNK, "", 0);
    gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
    gh.answer(
        "api---paginate",
        r#"[{"id":1,"body":"one","path":"src/a.rs","line":2,"original_line":2,"side":"LEFT","user":{"login":"x"},"author_association":"NONE"}]
               [{"id":2,"body":"two","original_line":5},{"id":3,"body":""}]"#,
        "",
        0,
    );

    let detail = pr_detail(&gh.program(), gh.dir(), search(), 9, None).unwrap();
    assert_eq!((detail.title.as_str(), detail.is_draft), ("T", true));
    assert_eq!(detail.diff, ONE_HUNK);

    let ids: Vec<&str> = detail.comments.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["rc-1", "rc-2", "ic-0", "R1"]);
    let links: Vec<&str> = detail
        .comments
        .iter()
        .map(|c| c.association.as_str())
        .collect();
    assert_eq!(links, ["NONE", "", "MEMBER", ""]);
    assert_eq!(detail.comments[1].line, Some(5));

    // On code changed since: GitHub gives its line in an older version only.
    assert!(detail.comments[1].outdated);
    assert!(!detail.comments[0].outdated);

    // On a line the change removes: its line is in the file before it.
    assert!(detail.comments[0].before);
    assert!(!detail.comments[1].before);

    assert_eq!(detail.comments_error, None);

    // The inline comments not read: the diff is still shown, and the detail says why they
    // are missing, not a list that reads as having none.
    gh.answer("api---paginate", "", "gh: HTTP 502\n", 1);
    let detail = pr_detail(&gh.program(), gh.dir(), search(), 9, None).unwrap();
    assert_ne!(detail.diff, "");
    assert!(detail.comments.iter().all(|c| !c.is_review_comment));
    assert!(detail.comments_error.unwrap().contains("502"));
    assert!(pr_comments(&gh.program(), gh.dir(), search(), 9).is_err());

    // Nor a list that a page GitHub sent as an error cut short.
    gh.answer(
        "api---paginate",
        r#"[{"id":1,"body":"one"}] {"message":"API rate limit exceeded"}"#,
        "",
        0,
    );
    assert!(pr_comments(&gh.program(), gh.dir(), search(), 9).is_err());

    gh.answer("api---paginate", "[]", "", 0);
    gh.answer("pr-view", "not json", "", 0);
    assert!(pr_comments(&gh.program(), gh.dir(), search(), 9).is_err());

    gh.answer(
        "pr-view",
        r#"{"comments":[{"body":"talk"}],"reviews":[]}"#,
        "",
        0,
    );
    let none = r#"{"data":{"repository":{"pullRequest":{"reviewThreads":{"nodes":[]}}}}}"#;
    gh.answer("api-graphql", none, "", 0);
    assert_eq!(
        pr_comments(&gh.program(), gh.dir(), search(), 9)
            .unwrap()
            .len(),
        1
    );

    gh.answer("pr-diff", "", "gh: HTTP 406\n", 1);
    assert!(pr_detail(&gh.program(), gh.dir(), search(), 9, None).is_err());

    // The diff a review read is not asked for again: GitHub's refusal does not matter.
    let detail = pr_detail(
        &gh.program(),
        gh.dir(),
        search(),
        9,
        Some(ONE_HUNK.to_owned()),
    );
    assert_eq!(detail.unwrap().diff, ONE_HUNK);
}

#[test]
fn a_repository_is_resolved_with_its_host_and_only_from_a_whole_address() {
    let gh = FakeGh::new("gh-resolve");
    for (url, want) in [
        ("https://github.com/o/r\n", Some(("github.com", "o/r"))),
        (
            "https://ghe.example.com/team/tool",
            Some(("ghe.example.com", "team/tool")),
        ),
        ("http://ghe.local:8080/o/r", Some(("ghe.local:8080", "o/r"))),
        ("o/r", None),
        ("https://github.com/o", None),
        ("https://github.com/o/r/extra", None),
        ("https://github.com//r", None),
        ("https:///o/r", None),
        ("https://-x/o/r", None),
        ("", None),
    ] {
        gh.answer("repo-view", url, "", 0);
        let got = resolve_repo(&gh.program(), gh.dir(), search()).ok();
        let want = want.map(|(host, slug)| GhRepo {
            host: host.to_owned(),
            slug: slug.to_owned(),
        });
        assert_eq!(got, want, "{url:?}");
    }

    gh.answer("repo-view", "", "no repo", 1);
    assert!(resolve_repo(&gh.program(), gh.dir(), search()).is_err());
    assert_eq!(gh.calls().last().unwrap(), "repo view --json url --jq .url");
}

#[test]
fn an_enterprise_repository_s_review_and_comments_go_to_its_host() {
    let gh = FakeGh::new("gh-review-host");
    gh.answer("repo-view", "https://ghe.example.com/o/r\n", "", 0);
    gh.answer("api-repos_o_r_pulls_9_reviews", "{}", "", 0);
    gh.answer("api---paginate", "[]", "", 0);

    let comments = [comment("src/a.rs", 2, "inline")];
    let review = PrReviewSubmission {
        number: 9,
        verdict: PrReviewVerdict::Comment,
        body: "Summary",
        comments: &comments,
        commit_id: None,
        diff: Some(ONE_HUNK),
    };
    submit_pr_review(&gh.program(), gh.dir(), search(), &review).unwrap();
    assert_eq!(
        fetch_inline_pr_comments(&gh.program(), gh.dir(), search(), 9).unwrap(),
        []
    );

    let api: Vec<String> = gh
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("api"))
        .collect();
    assert_eq!(
        api,
        [
            "api --paginate repos/o/r/pulls/9/reviews?per_page=100 --hostname ghe.example.com",
            "api repos/o/r/pulls/9/reviews --hostname ghe.example.com --method POST --input -",
            "api --paginate repos/o/r/pulls/9/comments?per_page=100 --hostname ghe.example.com",
        ]
    );
}

#[test]
fn the_reviews_that_stand_are_told_with_who_is_still_awaited() {
    let gh = FakeGh::new("gh-standing");
    gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
    gh.answer("pr-view", r#"{"comments":[],"reviews":[]}"#, "", 0);
    gh.answer("api---paginate", "[]", "", 0);
    let review = |state: &str, login: &str, can_write: bool, commit: serde_json::Value| {
        serde_json::json!({
            "state": state, "author": { "login": login }, "commit": commit, "url": "u",
            "submittedAt": "s", "authorCanPushToRepository": can_write,
        })
    };
    let head = serde_json::json!({ "oid": "new" });
    let said = |own: bool, state: &str, body: &str, count: u64, reply_to: Option<&str>| {
        let reply_to = reply_to.map(|id| serde_json::json!({ "id": id }));
        serde_json::json!({
            "viewerDidAuthor": own, "state": state, "body": body,
            "submittedAt": format!("{state} {body}").trim(), "commit": { "oid": "old" },
            "comments": { "totalCount": count, "nodes": [{ "replyTo": reply_to }] },
        })
    };
    let pull = serde_json::json!({
        "headRefOid": "new",
        "viewerDidAuthor": true,
        "reviewThreads": { "nodes": [], "pageInfo": { "hasNextPage": false } },
        "latestOpinionatedReviews": { "nodes": [
            review("APPROVED", "ann", true, serde_json::json!({ "oid": "old" })),
            review("DISMISSED", "bob", true, head.clone()),
            review("CHANGES_REQUESTED", "leo", false, head),
            // A force push took its commit away.
            review("APPROVED", "zoe", true, serde_json::Value::Null),
        ] },
        "reviews": { "nodes": [
            said(true, "APPROVED", "", 0, None),
            said(true, "COMMENTED", "Rename it", 0, None),
            said(false, "APPROVED", "", 0, None),
            // Replies in conversations, or one comment, say nothing of the commits since.
            said(true, "COMMENTED", "", 2, Some("C1")),
            said(true, "COMMENTED", "", 1, None),
            said(true, "PENDING", "", 0, None),
        ] },
        "timelineItems": { "nodes": [{ "createdAt": "COMMENTED Rename it later" }] },
        // A team's name is not read: gh may lack the right to.
        "reviewRequests": { "nodes": [
            { "requestedReviewer": { "login": "mira" } },
            { "requestedReviewer": {} },
            { "requestedReviewer": null },
        ] },
    });
    let reply = serde_json::json!({ "data": { "repository": { "pullRequest": pull } } });
    gh.answer("api-graphql", &reply.to_string(), "", 0);

    let talk = pr_talk(&gh.program(), gh.dir(), search(), 9).unwrap();

    let told = |each: &GhPrReview| {
        let (author, state) = (each.author.clone(), each.state.clone());

        (author, state, each.can_write, each.outdated)
    };
    let stand: Vec<_> = talk.reviews.iter().map(told).collect();
    let want = |author: &str, state: &str, can_write, outdated| {
        (author.to_owned(), state.to_owned(), can_write, outdated)
    };
    assert_eq!(
        stand,
        [
            want("ann", "APPROVED", true, true),
            want("leo", "CHANGES_REQUESTED", false, false),
            want("zoe", "APPROVED", true, true),
        ]
    );
    assert_eq!(
        (talk.awaited, talk.awaited_others),
        (vec!["mira".to_owned()], 2)
    );
    assert_eq!(talk.head, "new");
    assert!(talk.is_own);
    let last = LastRead {
        commit: Some("old".to_owned()),
        at: "COMMENTED Rename it".to_owned(),
        base_changed: true,
    };
    assert_eq!(talk.last_read, Some(last));

    // What is read of the reply is asked for.
    let asked = gh.calls().join("\n");
    for field in [
        "headRefOid",
        "viewerDidAuthor",
        "latestOpinionatedReviews(first: 100)",
        "authorCanPushToRepository",
        "submittedAt",
        "commit { oid }",
        "reviewRequests(first: 100)",
        "reviews(last: 100)",
        "totalCount nodes { replyTo { id }",
        "BASE_REF_CHANGED_EVENT, AUTOMATIC_BASE_CHANGE_SUCCEEDED_EVENT, BASE_REF_FORCE_PUSHED_EVENT",
        "... on AutomaticBaseChangeSucceededEvent { createdAt }",
        "... on BaseRefForcePushedEvent { createdAt }",
        "... on Bot { login }",
    ] {
        assert!(asked.contains(field), "{field} in {asked}");
    }
}

#[test]
fn a_comment_is_resolved_with_its_conversation_or_none_is_listed() {
    let gh = FakeGh::new("gh-resolved");
    gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
    gh.answer("pr-view", r#"{"comments":[],"reviews":[]}"#, "", 0);
    let inline = r#"[{"id":1,"body":"done"},{"id":2,"body":"open"},
        {"id":3,"body":"thanks","in_reply_to_id":1},
        {"id":5,"body":"its first is deleted","in_reply_to_id":4}]"#;
    gh.answer("api---paginate", inline, "", 0);
    let threads = |page: &str| {
        format!(
            r#"{{"data":{{"repository":{{"pullRequest":{{"reviewThreads":{{"pageInfo":{page},
            "nodes":[{{"id":"T1","isResolved":true,"viewerCanReply":true,"viewerCanResolve":true,
            "viewerCanUnresolve":false,"comments":{{"nodes":[{{"databaseId":1}}]}}}},
            {{"isResolved":true,"comments":{{"nodes":[{{"databaseId":5}}]}}}},
            {{"isResolved":false,"comments":{{"nodes":[{{"databaseId":2}}]}}}}]}}}}}}}}}}"#
        )
    };
    let read = || pr_comments(&gh.program(), gh.dir(), search(), 9);

    gh.answer("api-graphql", &threads(r#"{"hasNextPage":false}"#), "", 0);
    let listed = read().unwrap();
    let resolved: Vec<_> = listed.iter().map(|c| (c.id.as_str(), c.resolved)).collect();
    let want = [
        ("rc-1", true),
        ("rc-2", false),
        ("rc-3", true),
        ("rc-5", true),
    ];
    assert_eq!(resolved, want);
    assert_eq!(listed[2].reply_to.as_deref(), Some("rc-1"));
    let thread = listed[2].thread.as_ref().unwrap();
    assert_eq!(
        (thread.id.as_str(), thread.can_reply, thread.can_settle),
        ("T1", true, false)
    );

    // Not known for all: a resolved one would read as still to address.
    let endless = threads(r#"{"hasNextPage":true,"endCursor":"c\"1"}"#);
    gh.answer("api-graphql", &endless, "", 0);
    assert!(read().is_err());
    let asked = gh.calls().join("\n");
    assert!(asked.contains(r#"after: "c\"1""#), "{asked}");

    let refused = r#"{"data":{"repository":null},"errors":[{"message":"not yours to read"}]}"#;
    gh.answer("api-graphql", refused, "", 1);
    let said = read().unwrap_err().to_string();
    assert!(said.contains("not yours to read"), "{said}");
}

#[test]
fn a_conversation_is_resolved_once_github_says_so() {
    let gh = FakeGh::new("gh-settle");
    gh.answer("repo-view", "https://github.com/o/r\n", "", 0);
    let settle = |resolved| {
        conversation::settle_thread(&gh.program(), gh.dir(), search(), (9, "T\"1"), resolved)
    };

    // One answer for both calls: whose conversation it is, and that it is resolved.
    let done = |slug: &str| {
        format!(
            r#"{{"data":{{"node":{{"pullRequest":{{"number":9,"repository":{{"nameWithOwner":"{slug}"}}}}}},
            "resolveReviewThread":{{"thread":{{"isResolved":true}}}}}}}}"#
        )
    };
    gh.answer("api-graphql", &done("else/r"), "", 0);
    assert!(matches!(settle(true), Err(Error::BadRequest(_))));
    assert!(!gh.calls().join("\n").contains("mutation"));

    gh.answer("api-graphql", &done("O/r"), "", 0);
    settle(true).unwrap();
    let asked = gh.calls().join("\n");
    assert!(asked.contains(r#"threadId: "T\"1""#), "{asked}");
    assert!(settle(false).is_err());

    let refused = r#"{"data":{"resolveReviewThread":null},"errors":[{"message":"not yours"}]}"#;
    gh.answer("api-graphql", refused, "", 1);
    let said = settle(true).unwrap_err().to_string();
    assert!(said.contains("not yours"), "{said}");
}

#[test]
fn json_pages_joins_pages_and_refuses_a_list_with_a_page_that_is_not_an_array() {
    assert_eq!(json_pages("[1,2]\n[3]").map(|items| items.len()), Some(3));
    assert_eq!(json_pages(""), Some(Vec::new()));
    assert_eq!(json_pages("[1] {\"message\":\"x\"} [2]"), None);
    assert_eq!(json_pages("[1] [2"), None);
    assert_eq!(json_pages("not json"), None);
}

#[test]
fn remote_url_host_parses_https_ssh_scp_and_ipv6_urls() {
    assert_eq!(
        remote_url_host("https://github.com/org/repo.git"),
        Some("github.com")
    );
    assert_eq!(
        remote_url_host("ssh://git@ghe.example.com:2222/org/repo.git"),
        Some("ghe.example.com")
    );
    assert_eq!(
        remote_url_host("git@github.com:org/repo.git"),
        Some("github.com")
    );
    assert_eq!(
        remote_url_host("https://[::1]:8443/org/repo.git"),
        Some("[::1]")
    );
    assert_eq!(remote_url_host("git@[::1]:org/repo.git"), Some("[::1]"));

    assert_eq!(remote_url_host("/local/path/repo"), None);
    assert_eq!(remote_url_host("/Users/a@corp/repo"), None);
}
