//! How a pipeline's work reaches GitHub: the pull request's title and text as the agent that
//! did the work wrote them (`written.rs`), and the step Autopilot takes of itself when a
//! pipeline it launched completes (`Runner::take_autopilot_step`): a draft pull request for
//! an issue it built, a push for a fix of failing checks. Against a real remote (a bare
//! repository beside the test's) and a fake `gh` first on the search path, which writes its
//! arguments to `calls` beside it and a new pull request's body to `body`, fails while a
//! `fail` file is there, and gives a pull request's head from `head` and `branch`.

use super::hub::{
    enable_autopilot, sample_auto_issue, sample_opened_event, set_autopilot, turn_autopilot,
};
use super::pipeline::{issue, pipeline, start, thread_record, wait_for_pipeline};
use super::pull::{ask, settled};
use super::*;
use crate::run::{FLOOR, OpenOnly, TestDisk};

const AUTOPILOT: &str = "postil://localhost/api/autopilot";

const FAKE_GH: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/calls"
if [ -f "$dir/fail" ]; then
  echo "gh: not logged in to github.com" >&2
  exit 1
fi
if [ "$1 $2" = "pr view" ] && [ -f "$dir/state" ]; then
  cat "$dir/state"
  exit 0
fi
case "$1 $2" in
"pr create") cat > "$dir/body"; echo "https://github.com/owner/repo/pull/7" ;;
"pr diff") printf 'diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\n' ;;
"pr view") printf '{"number":12,"title":"Make a say b","headRefOid":"%s","headRefName":"%s","isCrossRepository":false}\n' \
  "$(cat "$dir/head" 2>/dev/null)" "$(cat "$dir/branch" 2>/dev/null)" ;;
"repo view") echo https://github.com/owner/repo ;;
esac
"#;

/// A repository whose `origin` is a bare repository beside it, with `trunk` pushed, and a
/// site whose agent is the fake agent in `scenario` and whose search path finds the fake `gh`
/// first. Returns the folder of the fake `gh`, and the bare repository.
fn published(name: &str, scenario: &str) -> (TempRepo, Site, mpsc::Receiver<()>, PathBuf, PathBuf) {
    let repo = TempRepo::new(name);
    repo.write("a.txt", "a\n");
    let gh = repo.home().join("test-gh");
    fs::create_dir_all(&gh).unwrap();
    fs::write(gh.join("gh"), FAKE_GH).unwrap();
    fs::set_permissions(gh.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();

    let bare = repo.home().join("remote.git");
    git_out(
        &repo.root,
        &["init", "--quiet", "--bare", bare.to_str().unwrap()],
    );

    let (site, nudges) = super::pipeline::site_with(&repo, scenario, std::slice::from_ref(&gh));

    repo.git(&["remote", "add", "origin", bare.to_str().unwrap()]);
    repo.git(&["push", "--quiet", "origin", "trunk"]);

    (repo, site, nudges, gh, bare)
}

/// What the fake `gh` was asked, a line a call; empty before any.
fn calls(gh: &Path) -> String {
    fs::read_to_string(gh.join("calls")).unwrap_or_default()
}

/// How many pull requests the fake `gh` was asked to open.
fn opened(gh: &Path) -> usize {
    calls(gh).matches("pr create").count()
}

/// The pipeline of item `number` once Autopilot's step for it is over, however it ended.
fn stepped(site: &Site, number: u64) -> serde_json::Value {
    let deadline = Instant::now() + 3 * WAIT;
    loop {
        let list = get_json(site, "postil://localhost/api/pipelines");
        let found = list
            .as_array()
            .unwrap()
            .iter()
            .find(|pipeline| pipeline["number"] == number);
        if let Some(found) = found
            && !found["autopilotEnd"].is_null()
            && found["autopilotEnd"]["state"] != "underWay"
        {
            return found.clone();
        }

        assert!(
            Instant::now() < deadline,
            "Autopilot's step for #{number} never ended: {list}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Autopilot's history, newest first, as `(outcome, detail)`.
fn history(site: &Site) -> Vec<(String, String)> {
    get_json(site, AUTOPILOT)["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["outcome"].as_str().unwrap().to_owned(),
                entry["detail"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// What the record of thread `id` of `repo` says of its being untrusted: nothing when it is not.
fn marked_untrusted(repo: &TempRepo, id: &str) -> Option<bool> {
    let file = repo.root.join(".git/postil/threads.json");
    let record: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    let threads = record["threads"].as_array().unwrap();
    let thread = threads.iter().find(|thread| thread["id"] == id).unwrap();

    thread["untrusted"].as_bool()
}

/// Makes `command` the check of `repo`'s work in the settings.
fn set_check(site: &Site, repo: &TempRepo, command: &str) {
    set_autopilot(site, |ap| {
        ap["checkCommands"] = serde_json::json!({ repo.root.to_str().unwrap(): command });
    });
}

/// Has Autopilot build issue `number`, labelled for it, with a check that passes, and returns its
/// pipeline once Autopilot's step for it is over.
fn built_by_autopilot(site: &Site, repo: &TempRepo, number: u64) -> serde_json::Value {
    built_with_check(site, repo, number, Some("test -f a.txt"))
}

/// As [`built_by_autopilot`], with `check` as the check of the work, or none set.
fn built_with_check(
    site: &Site,
    repo: &TempRepo,
    number: u64,
    check: Option<&str>,
) -> serde_json::Value {
    enable_autopilot(site, &[]);
    if let Some(check) = check {
        set_check(site, repo, check);
    }

    let path = repo.root.to_string_lossy().into_owned();
    let item = sample_auto_issue(&path, number, "Fix the typo");
    site.hub.seed_snapshot(&path, vec![item.clone()]);

    let event = sample_opened_event("ev-built", &item);
    site.process_autopilot_events(std::slice::from_ref(&event), std::slice::from_ref(&item));
    let done = stepped(site, number);

    // The same event again launches nothing, and takes no step a second time.
    site.process_autopilot_events(&[event], &[item]);

    done
}

/// An issue closed on GitHub while Autopilot built it gets no pull request: the work is left to
/// the engineer, saying why.
#[test]
fn autopilot_opens_no_pull_request_for_an_issue_closed_meanwhile() {
    let (repo, site, _nudges, gh, _bare) = published("finish-issue-closed", "pipeline-pr");
    enable_autopilot(&site, &[]);
    set_check(&site, &repo, "test -f a.txt");
    let path = repo.root.to_string_lossy().into_owned();
    let item = sample_auto_issue(&path, 5, "Fix the typo");
    site.hub.seed_snapshot(&path, Vec::new());

    let event = sample_opened_event("ev-closed", &item);
    site.process_autopilot_events(&[event], &[item]);
    let done = stepped(&site, 5);
    assert_eq!(done["autopilotEnd"]["state"], "left", "{done}");
    assert_eq!(
        done["autopilotEnd"]["why"],
        "issue #5 was closed on GitHub while it was worked on"
    );
    assert_eq!(opened(&gh), 0, "{}", calls(&gh));
}

/// A pull request closed without a merge keeps the work that opened it, not the reviews of it;
/// once its issue is closed too, whichever GitHub tells first, that work goes as well.
#[test]
fn a_closed_pull_request_keeps_its_work_until_its_issue_is_closed() {
    let (repo, site, nudges, gh, _bare) = published("finish-pull-closed", "pipeline-pr");
    let path = repo.root.to_string_lossy().into_owned();
    let id = start(&site, &issue("easy", 5, false));
    wait_for_pipeline(&site, &nudges, &id, "completed");
    assert_eq!(ask(&site, "pr", &id).0, StatusCode::OK);
    settled(&site, &nudges, &id);

    let review = serde_json::json!({
        "lane": "easy",
        "kind": "pullRequest",
        "number": 7,
        "title": "Its review",
        "headOid": git_out(&repo.root, &["rev-parse", "HEAD"]),
    });
    let review = start(&site, &review);
    wait_for_pipeline(&site, &nudges, &review, "completed");

    let runner = site.runner().unwrap();
    fs::write(gh.join("state"), "CLOSED\n").unwrap();
    site.hub
        .seed_snapshot(&path, vec![sample_auto_issue(&path, 5, "Still open")]);
    runner.follow_closed_pull(7);

    // The review's run holds its thread's lock a moment past the end it tells of, and nothing is
    // retired under it: asked again until it is let go.
    let deadline = Instant::now() + WAIT;
    while runner.pipeline(&review).is_some() {
        assert!(Instant::now() < deadline, "{review} was not retired");
        std::thread::sleep(Duration::from_millis(50));
        runner.follow_closed_pull(7);
    }

    let record = settled(&site, &nudges, &id);
    assert_eq!(record["pullRequest"]["state"], "closed", "{record}");
    assert!(runner.pipeline(&id).is_some());

    site.hub.seed_snapshot(&path, Vec::new());
    runner.follow_closed_pull(7);
    let deadline = Instant::now() + 3 * WAIT;
    while runner.pipeline(&id).is_some() {
        nudged(&nudges, deadline, || format!("{id} was not retired"));
    }
}

/// The implementer ends its reply with the pull request between marks and its report after
/// them. Both are read: the report is the reply's last block still, and the pull request an
/// engineer then asks for is opened with the agent's title and text, not with what it said
/// in the middle of its turn. An engineer's own pipeline stops for them, as it did.
#[test]
fn a_pull_request_is_opened_with_the_title_and_text_its_agent_wrote() {
    let (repo, site, nudges, gh, _bare) = published("finish-agent-text", "pipeline-pr");
    let id = start(&site, &issue("easy", 61, false));
    let done = wait_for_pipeline(&site, &nudges, &id, "completed");
    assert_eq!(
        done["pullText"],
        serde_json::json!({
            "title": "Split the slot lock",
            "body": "Runs no longer wait on each other.\n\n```json\n{\"example\": true}\n```",
        }),
        "{done}"
    );
    assert!(done["autopilot"].is_null(), "{done}");
    assert!(done["autopilotEnd"].is_null(), "{done}");
    assert_eq!(marked_untrusted(&repo, &id), None);

    // The run logs both blocks: the pull request's as the reply holds it, and the report.
    let implement = done["implementRunId"].as_str().unwrap();
    let run = get_json(&site, &format!("{RUN}?id={implement}"));
    let entry = |kind: &str| {
        run["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["kind"] == kind)
            .unwrap_or_else(|| panic!("no {kind} in {run}"))
            .clone()
    };
    let block = entry("pullText")["block"].as_str().unwrap().to_owned();
    assert!(block.starts_with("<pull-request>\n<title>Split"), "{block}");
    assert!(block.ends_with("</body>\n</pull-request>"), "{block}");
    assert_eq!(
        entry("report")["report"]["checks"][0]["command"],
        "cargo test",
        "{run}"
    );

    // Nothing was opened for an engineer's pipeline: it waits for them.
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(opened(&gh), 0, "{}", calls(&gh));
    assert!(thread_record(&repo, &id)["pullRequest"].is_null());

    assert_eq!(ask(&site, "pr", &id).0, StatusCode::OK);

    let record = settled(&site, &nudges, &id);
    assert_eq!(
        record["pullRequest"]["url"], "https://github.com/owner/repo/pull/7",
        "{record}"
    );

    let branch = record["branch"].as_str().unwrap();
    assert!(
        calls(&gh).contains(&format!(
            "pr create --draft --base trunk --head {branch} --title Split the slot lock \
             (#61) --body-file -"
        )),
        "{}",
        calls(&gh)
    );

    let body = fs::read_to_string(gh.join("body")).unwrap();
    assert_eq!(
        body,
        format!(
            "Closes #61\n\nImplemented in Postil (Easy Lane, thread {id}).\n\nRuns no longer \
             wait on each other.\n\n```json\n{{\"example\": true}}\n```\n\n### Changes\n- `A` \
             `implemented.txt`\n"
        )
    );
}

/// An agent's text that names other issues with closing keywords ("whoever fixes #1") opens a
/// pull request that closes the issue it built and no other: every other keyword has a word
/// joiner after its first letter, code spans are left as written, and the Hub reads the body
/// as GitHub would, as closing the one issue.
#[test]
fn a_pull_request_closes_the_issue_it_built_and_no_other() {
    let (_repo, site, nudges, gh, _bare) = published("finish-strays", "pipeline-pr-strays");
    let id = start(&site, &issue("easy", 61, false));
    wait_for_pipeline(&site, &nudges, &id, "completed");
    assert_eq!(ask(&site, "pr", &id).0, StatusCode::OK);
    settled(&site, &nudges, &id);

    let j = crate::github::closing::JOINER;
    assert!(
        calls(&gh).contains(&format!(
            "--title Split the slot lock, which f{j}ixes #3 (#61) --body-file -"
        )),
        "{}",
        calls(&gh)
    );

    let body = fs::read_to_string(gh.join("body")).unwrap();
    assert_eq!(
        body,
        format!(
            "Closes #61\n\nImplemented in Postil (Easy Lane, thread {id}).\n\nWhoever f{j}ixes #1 \
             should shorten the comment. C{j}loses: owner/repo#2.\n\n`fixes #4` is code.\n\n\
             ### Changes\n- `A` `implemented.txt`\n"
        )
    );

    let repo = Some(("github.com", "owner/repo"));
    assert_eq!(crate::hub::closing_issue_numbers(&body, repo), vec![61]);
}

/// The judge that fixes writes last: the text it writes of the work replaces the
/// implementer's, and its verdicts are read as they were.
#[test]
fn the_judge_that_fixes_has_the_say_on_the_pull_request_s_text() {
    let (_repo, site, nudges, gh, _bare) = published("finish-judge-text", "pipeline-pr-finds");
    let id = start(&site, &issue("middle", 53, false));
    let done = wait_for_pipeline(&site, &nudges, &id, "completed");
    assert_eq!(done["findings"][0]["verdict"]["word"], "accepted", "{done}");
    assert_eq!(done["pullText"]["title"], "Read the slot lazily", "{done}");

    assert_eq!(ask(&site, "pr", &id).0, StatusCode::OK);
    settled(&site, &nudges, &id);

    let body = fs::read_to_string(gh.join("body")).unwrap();
    assert!(
        body.contains("\n\nThe judge's account of the work.\n\n### Changes\n"),
        "{body}"
    );
    assert!(!body.contains("Runs no longer wait"), "{body}");
}

/// A turn that ends badly logs no pull request, however whole the one its reply holds: its
/// work is not what a pull request would be opened with.
#[test]
fn a_turn_that_ends_badly_logs_no_pull_request() {
    let (_repo, site, nudges, _gh, _bare) = published("finish-refused", "pipeline-pr-refused");
    let id = start(&site, &issue("easy", 61, false));
    let done = wait_for_pipeline(&site, &nudges, &id, "failed");
    assert!(done["pullText"].is_null(), "{done}");

    let implement = done["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|stage| stage["kind"] == "implement")
        .and_then(|stage| stage["runId"].as_str())
        .unwrap_or_else(|| panic!("no implementer's run in {done}"));
    let run = get_json(&site, &format!("{RUN}?id={implement}"));
    let entries = run["entries"].as_array().unwrap();
    assert!(
        entries.iter().any(|entry| entry["kind"] == "message"
            && entry["text"]
                .as_str()
                .unwrap_or_default()
                .contains("<pull-request>")),
        "{run}"
    );
    assert!(
        entries.iter().all(|entry| entry["kind"] != "pullText"),
        "{run}"
    );
}

/// An agent that wrote no pull request leaves Postil to put one together, from the message
/// its implementer ended on alone: never from what it said before that. Its first turn ended
/// with no report, so it was asked for one once, and what it ended on is that turn's last
/// message, with its report left out.
#[test]
fn without_the_agent_s_text_a_pull_request_says_only_what_its_implementer_ended_on() {
    let (_repo, site, nudges, gh, _bare) = published("finish-no-text", "pipeline");
    let id = start(&site, &issue("easy", 61, false));
    let done = wait_for_pipeline(&site, &nudges, &id, "completed");
    assert!(done["pullText"].is_null(), "{done}");

    assert_eq!(ask(&site, "pr", &id).0, StatusCode::OK);
    settled(&site, &nudges, &id);
    assert!(
        calls(&gh).contains("--title Split the slot lock (#61) --body-file -"),
        "{}",
        calls(&gh)
    );

    let body = fs::read_to_string(gh.join("body")).unwrap();
    assert!(
        body.starts_with(&format!(
            "Closes #61\n\nImplemented in Postil (Easy Lane, thread {id}).\n\n### \
             Summary\nAll reviews are done.\n\n### Changes\n"
        )),
        "{body}"
    );

    // The fake agent says its prompt back first, and counts its prompts: neither is its end.
    assert!(
        !body.contains("got ") && !body.contains("prompt 2") && !body.contains("```json"),
        "{body}"
    );
}

/// OpenCode that wrote a plugin into the worktree in a turn that ended with no report is not
/// asked for one, as it may load the plugin at that prompt: the run says it has none.
#[test]
fn an_opencode_implementer_that_wrote_a_plugin_is_not_asked_for_its_report() {
    let (_repo, site, nudges, _gh, _bare) = published("finish-opencode-plugin", "pipeline");
    let command = format!("{} opencode writes-plugin", fake_agent("pipeline"));
    set_agents(&site, &[("Fake", &command)], "Fake");

    let id = start(&site, &issue("easy", 63, false));
    let done = wait_for_pipeline(&site, &nudges, &id, "completed");
    let implement = done["implementRunId"].as_str().unwrap();
    let run = get_json(&site, &format!("{RUN}?id={implement}"));
    let kinds: Vec<&str> = run["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["kind"].as_str())
        .filter(|kind| ["reportAsked", "noReport", "report", "ended"].contains(kind))
        .collect();
    assert_eq!(kinds, ["noReport", "ended"], "{run}");
}

/// An implementer whose turn ends while subagents it started in the background still run
/// says only that (issue #229): it is asked for its report once, in its own conversation, and
/// a pull request Postil puts together never takes what it ended on, which is no account of
/// the work, for its summary.
#[test]
fn an_implementer_that_never_reports_is_asked_once_and_its_last_words_are_no_summary() {
    let (_repo, site, nudges, gh, _bare) = published("finish-unreported", "pipeline-unreported");
    let id = start(&site, &issue("easy", 62, false));
    let done = wait_for_pipeline(&site, &nudges, &id, "completed");
    let implement = done["implementRunId"].as_str().unwrap();
    let run = get_json(&site, &format!("{RUN}?id={implement}"));
    let kinds: Vec<&str> = run["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| entry["kind"].as_str())
        .filter(|kind| ["reportAsked", "noReport", "report", "ended"].contains(kind))
        .collect();
    assert_eq!(kinds, ["reportAsked", "noReport", "ended"], "{run}");

    let messages: Vec<&str> = run["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["kind"] == "message")
        .filter_map(|entry| entry["text"].as_str())
        .collect();
    assert!(messages.contains(&"prompt 2"), "{run}");
    assert!(!messages.contains(&"prompt 3"), "asked once only: {run}");

    assert_eq!(ask(&site, "pr", &id).0, StatusCode::OK);
    settled(&site, &nudges, &id);

    let body = fs::read_to_string(gh.join("body")).unwrap();
    assert!(
        body.starts_with(&format!(
            "Closes #62\n\nImplemented in Postil (Easy Lane, thread {id}).\n\n### \
             Summary\nResolves #62: Split the slot lock.\n\n### Changes\n"
        )),
        "{body}"
    );
    assert!(!body.contains("still running"), "{body}");
}

/// An issue Autopilot builds ends as a draft pull request, opened once with the agent's
/// title and text, and its history says so.
#[test]
fn an_issue_autopilot_builds_ends_as_a_draft_pull_request_opened_once() {
    let (repo, site, nudges, gh, bare) = published("finish-autopilot-opens", "pipeline-pr");
    let done = built_by_autopilot(&site, &repo, 5);
    assert_eq!(done["autopilot"], "implementEasyIssue", "{done}");
    assert_eq!(done["autopilotEnd"], serde_json::json!({ "state": "done" }));

    let id = done["id"].as_str().unwrap();

    let record = settled(&site, &nudges, id);
    assert_eq!(
        record["pullRequest"]["url"], "https://github.com/owner/repo/pull/7",
        "{record}"
    );
    assert_eq!(record["pullRequest"]["isDraft"], true, "{record}");
    assert_eq!(marked_untrusted(&repo, id), Some(true));

    let branch = record["branch"].as_str().unwrap();
    assert_eq!(
        git_out(&bare, &["rev-parse", &format!("refs/heads/{branch}")]),
        record["tip"].as_str().unwrap()
    );
    assert_eq!(opened(&gh), 1, "{}", calls(&gh));
    assert!(
        calls(&gh).contains("pr create --draft --base trunk")
            && calls(&gh).contains("--title Split the slot lock (#5) --body-file -"),
        "{}",
        calls(&gh)
    );

    let body = fs::read_to_string(gh.join("body")).unwrap();
    assert!(
        body.starts_with("Closes #5\n\nImplemented in Postil (Easy Lane"),
        "{body}"
    );
    assert!(
        body.contains("Runs no longer wait on each other."),
        "{body}"
    );

    let history = history(&site);
    assert_eq!(history.len(), 2, "{history:?}");
    assert_eq!(
        history[0],
        (
            "openedPullRequest".to_owned(),
            "Opened the draft pull request".to_owned()
        )
    );
    assert_eq!(history[1].0, "launched");

    // Kept with the pipeline: a window opened later reads it from the file.
    let stored = fs::read_to_string(repo.root.join(".git/postil/pipelines.json")).unwrap();
    assert!(
        stored.contains(r#""autopilot": "implementEasyIssue""#),
        "{stored}"
    );
    assert!(stored.contains(r#""state": "done""#), "{stored}");
}

/// Each stage of an issue Autopilot builds starts in the sandbox.
#[test]
fn an_issue_autopilot_builds_is_built_in_the_sandbox() {
    let (repo, site, nudges, _gh, _bare) = published("finish-autopilot-sandbox", "pipeline-pr");
    let starts = repo.home().join("starts");
    let script = repo.home().join("agent.sh");
    fs::write(
        &script,
        format!(
            "echo \"$POSTIL_TEST_SANDBOX\" >> '{}'\nexec {}\n",
            starts.display(),
            fake_agent("pipeline-pr")
        ),
    )
    .unwrap();
    set_agents(
        &site,
        &[("Fake", &format!("/bin/sh {}", script.display()))],
        "Fake",
    );

    let done = built_by_autopilot(&site, &repo, 5);
    settled(&site, &nudges, done["id"].as_str().unwrap());

    let told = fs::read_to_string(&starts).unwrap();
    assert!(!told.is_empty(), "{done}");
    assert!(
        told.lines().all(|sandbox| sandbox == "UntrustedWorktree"),
        "{told}"
    );
}

/// Autopilot turned off while a pipeline it launched runs takes no further step (owner's
/// choice, issue #276): the pipeline finishes, and its draft pull request is not opened on
/// GitHub but left for the engineer, who opens it as for their own pipeline.
#[test]
fn autopilot_turned_off_while_its_pipeline_runs_opens_no_pull_request() {
    let (repo, site, nudges, gh, _bare) = published("finish-autopilot-off", "pipeline-pr");
    enable_autopilot(&site, &[]);

    let path = repo.root.to_string_lossy().into_owned();
    let item = sample_auto_issue(&path, 5, "Fix the typo");
    site.hub.seed_snapshot(&path, vec![item.clone()]);

    let event = sample_opened_event("ev-off", &item);
    site.process_autopilot_events(&[event], &[item]);
    turn_autopilot(&site, false);

    let done = stepped(&site, 5);
    assert_eq!(done["status"], "completed", "{done}");

    let why = "Autopilot was turned off";
    assert_eq!(
        done["autopilotEnd"],
        serde_json::json!({ "state": "left", "why": why })
    );

    let id = done["id"].as_str().unwrap();
    assert_eq!(opened(&gh), 0, "{}", calls(&gh));
    assert!(thread_record(&repo, id)["pullRequest"].is_null());
    assert_eq!(
        history(&site)[0],
        (
            "skippedPullRequest".to_owned(),
            format!("Left for you to open the draft pull request: {why}")
        )
    );

    assert_eq!(ask(&site, "pr", id).0, StatusCode::OK);

    let record = settled(&site, &nudges, id);
    assert!(!record["pullRequest"].is_null(), "{record}");
    assert_eq!(opened(&gh), 1);
}

/// With no text of the agent's, Autopilot opens nothing: the work waits at Open PR as an
/// engineer's would, the pipeline and the history say why, and the engineer's own Open PR
/// opens it.
#[test]
fn autopilot_opens_no_pull_request_its_agent_wrote_no_text_for() {
    let (repo, site, nudges, gh, _bare) = published("finish-autopilot-leaves", "pipeline");
    let done = built_by_autopilot(&site, &repo, 5);
    let why = "the agent wrote no title and text for the pull request";
    assert_eq!(
        done["autopilotEnd"],
        serde_json::json!({ "state": "left", "why": why })
    );

    let id = done["id"].as_str().unwrap();
    assert_eq!(opened(&gh), 0, "{}", calls(&gh));
    assert!(thread_record(&repo, id)["pullRequest"].is_null());
    assert_eq!(
        history(&site)[0],
        (
            "skippedPullRequest".to_owned(),
            format!("Left for you to open the draft pull request: {why}")
        )
    );

    assert_eq!(ask(&site, "pr", id).0, StatusCode::OK);

    let record = settled(&site, &nudges, id);
    assert!(!record["pullRequest"].is_null(), "{record}");
    assert_eq!(opened(&gh), 1);
    assert_eq!(
        history(&site).len(),
        2,
        "an engineer's step is not Autopilot's"
    );
}

/// Work that changes what GitHub runs is not sent there before the engineer read it: it stops, they
/// are told, and nothing else waits for it (owner's choice, 2026-12-27).
#[test]
fn autopilot_asks_before_it_sends_a_workflow_and_goes_on_with_the_rest() {
    let (repo, site, nudges, gh, bare) = published("finish-autopilot-asks", "pipeline-pr");
    enable_autopilot(&site, &[]);
    set_check(&site, &repo, "test -f a.txt");

    let path = repo.root.to_string_lossy().into_owned();
    let mut risky = sample_auto_issue(&path, 5, "Speed up the workflow");
    risky.recommended_lane = crate::lane::Lane::Easy;
    let plain = sample_auto_issue(&path, 6, "Fix the typo");
    // One listed at a time: beside another, an issue waits for its evaluation first.
    let comes = |item: &crate::hub::HubItem| {
        site.hub.seed_snapshot(&path, vec![item.clone()]);
        let event = sample_opened_event("ev", item);
        site.process_autopilot_events(&[event], std::slice::from_ref(item));

        stepped(&site, item.number)
    };

    let asks = comes(&risky);
    let why = "it changes a workflow: .github/workflows/ci.yml";
    assert_eq!(asks["status"], "completed", "{asks}");
    assert_eq!(
        asks["autopilotEnd"],
        serde_json::json!({ "state": "asks", "why": why })
    );
    assert_eq!(opened(&gh), 0, "{}", calls(&gh));
    let branches = || git_out(&bare, &["branch", "--format=%(refname:short)"]);
    assert_eq!(branches(), "trunk", "nothing was pushed");

    let says = format!("Stopped to ask you before it could open the draft pull request: {why}");
    assert_eq!(history(&site)[0], ("askedFirst".to_owned(), says.clone()));
    let events = get_json(&site, "postil://localhost/api/hub");
    let told = &events["events"][0];
    assert_eq!(told["summary"], says, "{events}");
    assert_eq!(told["read"], false, "{events}");

    let done = comes(&plain);
    assert_eq!(done["autopilotEnd"]["state"], "done", "{done}");
    assert_eq!(opened(&gh), 1, "{}", calls(&gh));

    // Read, it is the engineer's to open.
    let id = asks["id"].as_str().unwrap();
    assert_eq!(ask(&site, "pr", id).0, StatusCode::OK);
    settled(&site, &nudges, id);
    assert_eq!(opened(&gh), 2);
    assert_answered(&site, 5);
}

/// What Autopilot asked about the work of item `number` is answered: its pipeline says no more
/// that it asks, and no entry of it waits in the Activity bell.
fn assert_answered(site: &Site, number: u64) {
    assert_eq!(stepped(site, number)["autopilotEnd"]["state"], "done");

    let hub = get_json(site, "postil://localhost/api/hub");
    let mut events = hub["events"].as_array().unwrap().iter();
    let asked = events.find(|event| {
        event["number"] == number && event["summary"].as_str().unwrap().starts_with("Stopped")
    });
    assert_eq!(asked.expect("it was told")["read"], true, "{hub}");
}

/// Whatever the agent says of its checks, Autopilot opens nothing when its log shows one that
/// failed, or none: the work waits at Open PR, and says why.
#[test]
fn autopilot_opens_no_pull_request_whose_checks_failed_or_never_ran() {
    let cases = [
        ("pipeline-pr-fails", "the check `cargo test` failed"),
        (
            "pipeline-pr-unchecked",
            "the agent says the check `cargo test` passed, and its run log does not show it",
        ),
    ];
    for (scenario, why) in cases {
        let (repo, site, _nudges, gh, _bare) = published(&format!("finish-{scenario}"), scenario);
        let done = built_by_autopilot(&site, &repo, 5);
        assert_eq!(done["status"], "completed", "{done}");
        assert_eq!(
            done["autopilotEnd"],
            serde_json::json!({ "state": "left", "why": why })
        );
        assert_eq!(opened(&gh), 0, "{}", calls(&gh));
        assert_eq!(
            history(&site)[0],
            (
                "skippedPullRequest".to_owned(),
                format!("Left for you to open the draft pull request: {why}")
            )
        );
    }
}

/// Autopilot opens a pull request only at a commit the check set in Settings passed on: with none
/// set, one that fails, or one that leaves the worktree changed or on another commit, the work
/// waits at Open PR and says why.
#[test]
fn autopilot_opens_no_pull_request_your_check_did_not_pass() {
    let cases = [
        (
            "unset",
            None,
            "Settings, Autopilot, has no check command for this repository",
        ),
        (
            "fails",
            Some("echo 2 broke; echo GITHUB_TOKEN=abc >&2; exit 3"),
            "your check `echo 2 broke; echo GITHUB_TOKEN=*** >&2; exit 3` failed (exit 3): \
             2 broke GITHUB_TOKEN=***",
        ),
        (
            "writes",
            Some("echo c > a.txt"),
            "your check passed, and left its worktree changed: ",
        ),
        (
            "commits",
            Some("git -c user.name=a -c user.email=a@b.c commit --allow-empty -qm more"),
            "your check passed, and left another commit checked out",
        ),
    ];
    for (name, check, why) in cases {
        let (repo, site, _nudges, gh, _bare) =
            published(&format!("finish-check-{name}"), "pipeline-pr");
        let done = built_with_check(&site, &repo, 5, check);
        assert_eq!(done["autopilotEnd"]["state"], "left", "{done}");

        let said = done["autopilotEnd"]["why"].as_str().unwrap();
        assert!(said.starts_with(why), "{name}: {said}");
        assert_eq!(opened(&gh), 0, "{}", calls(&gh));

        // No failure of its pull request, which nobody tried to open.
        let record = thread_record(&repo, done["id"].as_str().unwrap());
        assert!(record["pullRequestWork"].is_null(), "{record}");
    }
}

/// The pipeline of item `number` once its check runs, which the check says by making `mark`.
fn while_checked(site: &Site, repo: &TempRepo, mark: &Path) {
    let path = repo.root.to_string_lossy().into_owned();
    let item = sample_auto_issue(&path, 5, "Fix the typo");
    site.hub.seed_snapshot(&path, vec![item.clone()]);
    site.process_autopilot_events(&[sample_opened_event("ev-check", &item)], &[item]);

    let deadline = Instant::now() + 3 * WAIT;
    while !mark.exists() {
        assert!(Instant::now() < deadline, "the check never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A check that runs too long is stopped, with what it started, and one under way as Autopilot is
/// turned off opens nothing once it passes.
#[test]
fn a_check_is_stopped_at_its_limit_and_one_that_passes_with_autopilot_off_opens_nothing() {
    let (repo, site, _nudges, gh, _bare) = published("finish-check-slow", "pipeline-pr");
    site.runner()
        .unwrap()
        .limit_check(Duration::from_millis(300));
    let done = built_with_check(&site, &repo, 5, Some("sleep 60 & sleep 60"));
    assert_eq!(
        done["autopilotEnd"]["why"],
        "your check `sleep 60 & sleep 60` was stopped: it ran for 0 s, the most it may"
    );
    assert_eq!(opened(&gh), 0, "{}", calls(&gh));

    let (repo, site, _nudges, gh, _bare) = published("finish-check-off", "pipeline-pr");
    let (mark, go) = (repo.home().join("mark"), repo.home().join("go"));
    enable_autopilot(&site, &[]);
    let wait = format!(
        "touch '{}'; while [ ! -f '{}' ]; do sleep 0.05; done",
        mark.display(),
        go.display()
    );
    set_check(&site, &repo, &wait);
    while_checked(&site, &repo, &mark);
    turn_autopilot(&site, false);
    fs::write(&go, "").unwrap();

    let done = stepped(&site, 5);
    assert_eq!(done["autopilotEnd"]["why"], "Autopilot was turned off");
    assert_eq!(opened(&gh), 0, "{}", calls(&gh));
}

/// The work moved on once its check passed: nothing is sent at a commit the check did not see.
#[test]
fn a_pull_request_is_refused_at_a_commit_your_check_did_not_pass_on() {
    let (repo, site, _nudges, gh, _bare) = published("finish-check-moved", "pipeline-pr");
    let done = built_with_check(&site, &repo, 5, Some("false"));
    let id = done["id"].as_str().unwrap();

    let error = site
        .runner()
        .unwrap()
        .open_pull_request(id, Some(OpenOnly::Checked("0000000")), |_| {
            panic!("nothing was started")
        })
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "its thread is no longer at the commit your check passed on"
    );
    assert_eq!(opened(&gh), 0, "{}", calls(&gh));
}

/// Postil failing between the check and the opening ends the step, which nothing else would.
#[test]
fn a_panic_once_the_check_passed_fails_the_step() {
    let (repo, site, _nudges, gh, _bare) = published("finish-check-panic", "pipeline-pr");
    site.runner().unwrap().panic_next("checked");

    let done = built_by_autopilot(&site, &repo, 5);
    assert_eq!(done["autopilotEnd"]["state"], "failed", "{done}");
    assert_eq!(opened(&gh), 0, "{}", calls(&gh));
    assert!(!site.runner().unwrap().busy());
}

/// Closing the project ends a check under way, which would otherwise outlive the window.
#[test]
fn closing_the_project_ends_its_check() {
    let (repo, site, _nudges, _gh, _bare) = published("finish-check-close", "pipeline-pr");
    let mark = repo.home().join("mark");
    enable_autopilot(&site, &[]);
    set_check(
        &site,
        &repo,
        &format!("echo $$ > '{0}.pid'; touch '{0}'; sleep 60", mark.display()),
    );
    while_checked(&site, &repo, &mark);

    let pid = fs::read_to_string(repo.home().join("mark.pid")).unwrap();
    site.runner().unwrap().close();

    let alive = || {
        std::process::Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .output()
            .unwrap()
            .status
            .success()
    };
    let deadline = Instant::now() + WAIT;
    while alive() {
        assert!(Instant::now() < deadline, "the check still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A fix is not pushed either when the check fails on it.
#[test]
fn autopilot_pushes_no_fix_your_check_fails_on() {
    let (repo, site, _nudges, gh, bare) = published("finish-fix-check", "pipeline-checks");
    let (pr, failed) = failing_pull_request(&repo, &site, &gh);
    set_check(&site, &repo, "false");
    site.process_autopilot_events(std::slice::from_ref(&failed), std::slice::from_ref(&pr));

    let done = stepped(&site, 12);
    assert_eq!(
        done["autopilotEnd"],
        serde_json::json!({ "state": "left", "why": "your check `false` failed (exit 1)" })
    );
    assert_eq!(
        git_out(&bare, &["rev-parse", "refs/heads/feature/fix"]),
        pr.head_oid.unwrap()
    );
}

/// A fix of failing checks is not pushed either when its agent ran no check, whatever it says.
#[test]
fn autopilot_pushes_no_fix_whose_check_its_log_does_not_show() {
    let (repo, site, _nudges, gh, bare) = published("finish-fix-unchecked", "pipeline");
    let (pr, failed) = failing_pull_request(&repo, &site, &gh);
    site.process_autopilot_events(std::slice::from_ref(&failed), std::slice::from_ref(&pr));
    let done = stepped(&site, 12);
    let why = "the agent says the check `cargo test` passed, and its run log does not show it";
    assert_eq!(
        done["autopilotEnd"],
        serde_json::json!({ "state": "left", "why": why })
    );
    assert_eq!(
        git_out(&bare, &["rev-parse", "refs/heads/feature/fix"]),
        pr.head_oid.unwrap()
    );
}

/// A pull request `gh` refuses to open is not tried again: the pipeline keeps why, the
/// thread shows it as any failed opening, and the engineer's Open PR opens it later.
#[test]
fn a_draft_autopilot_could_not_open_says_why_and_is_not_tried_again() {
    let (repo, site, nudges, gh, _bare) = published("finish-autopilot-fails", "pipeline-pr");
    fs::write(gh.join("fail"), "").unwrap();

    let done = built_by_autopilot(&site, &repo, 5);
    let id = done["id"].as_str().unwrap();

    assert_eq!(done["autopilotEnd"]["state"], "failed", "{done}");
    let why = done["autopilotEnd"]["why"].as_str().unwrap();
    assert!(
        why.contains("gh pr create failed") && why.contains("not logged in"),
        "{why}"
    );

    let record = settled(&site, &nudges, id);
    assert_eq!(record["pullRequestWork"]["kind"], "failed", "{record}");
    assert_eq!(record["pullRequestWork"]["error"], why, "{record}");
    assert!(record["pullRequest"].is_null(), "{record}");
    assert_eq!(
        history(&site)[0],
        (
            "failed".to_owned(),
            format!("Could not open the draft pull request: {why}")
        )
    );

    // Nothing tries again, with `gh` working again or not.
    fs::remove_file(gh.join("fail")).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(opened(&gh), 1, "{}", calls(&gh));
    assert_eq!(pipeline(&site, id)["autopilotEnd"]["state"], "failed");

    assert_eq!(ask(&site, "pr", id).0, StatusCode::OK);

    let record = settled(&site, &nudges, id);
    assert!(!record["pullRequest"].is_null(), "{record}");
    assert_eq!(opened(&gh), 2);
}

/// A pull request of the signed-in user whose checks fail, on branch `feature/fix` at the
/// repository's head, as the Hub holds it and as the fake `gh` gives it; and the event of
/// its failure.
fn failing_pull_request(
    repo: &TempRepo,
    site: &Site,
    gh: &Path,
) -> (crate::hub::HubItem, crate::hub::HubEvent) {
    let mut settings = get_json(site, SETTINGS)["settings"].clone();
    settings["autopilot"] = serde_json::json!({
        "enabled": true,
        "syncIntervalSecs": 120,
        "notifications": "off",
        "maxConcurrentPipelines": 1,
        "quotaPauseThresholdPercent": 80,
        "autoReviewPrs": false,
        "autoPlanHighPriorityIssues": false,
        "autoFixMyFailingCi": true,
        "ignoreLabels": [],
        "checkCommands": { repo.root.to_str().unwrap(): "test -f a.txt" },
    });
    let (status, reply) = save(site, &settings.to_string());
    assert_eq!(status, StatusCode::OK, "{reply}");
    site.autopilot.set_gh_user("github.com", Some("alice"));

    let head = git_out(&repo.root, &["rev-parse", "HEAD"]);

    repo.git(&["push", "--quiet", "origin", "HEAD:refs/heads/feature/fix"]);
    fs::write(gh.join("head"), &head).unwrap();
    fs::write(gh.join("branch"), "feature/fix").unwrap();

    let path = repo.root.to_string_lossy().into_owned();
    let mut pr = sample_auto_issue(&path, 12, "Make a say b");
    pr.kind = WorkKind::PullRequest;
    pr.url = "https://github.com/org/bg-b/pull/12".to_owned();
    pr.labels = Vec::new();
    pr.head_oid = Some(head.clone());
    pr.head_ref = Some("feature/fix".to_owned());
    pr.base_ref = Some("trunk".to_owned());
    pr.checks_state = Some("failing".to_owned());
    pr.settled_checks = crate::hub::SettledChecks::of(Some("failing"), pr.head_oid.as_ref());
    pr.author = "alice".to_owned();
    site.hub.seed_snapshot(&path, vec![pr.clone()]);

    let mut failed = sample_opened_event("ev-ci", &pr);
    failed.event_kind = crate::hub::HubEventKind::PrCiFailed;

    (pr, failed)
}

/// A fix Autopilot makes of a pull request's failing checks is pushed to the pull request's
/// branch, once, as the Push button pushes; the same pipeline started by an engineer waits
/// for their Push.
#[test]
fn a_fix_autopilot_makes_of_failing_checks_is_pushed_once() {
    let (repo, site, nudges, gh, bare) = published("finish-autopilot-pushes", "pipeline-checks");
    let (pr, failed) = failing_pull_request(&repo, &site, &gh);
    let head = pr.head_oid.clone().unwrap();
    let on_remote = || git_out(&bare, &["rev-parse", "refs/heads/feature/fix"]);

    // An engineer's own Fix & Ready of it stops for their Push.
    let own = start(
        &site,
        &serde_json::json!({
            "lane": "easy",
            "kind": "pullRequest",
            "number": 12,
            "title": "Make a say b",
            "url": "https://github.com/org/bg-b/pull/12",
            "writablePr": true,
            "baseBranch": "trunk",
            "headBranch": "feature/fix",
            "headOid": head,
        }),
    );
    let done = wait_for_pipeline(&site, &nudges, &own, "completed");
    assert!(done["autopilotEnd"].is_null(), "{done}");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(on_remote(), head, "nothing was pushed");

    let (status, reply) = post(
        &site,
        "postil://localhost/api/lane/gate/discard",
        &serde_json::json!({ "pipeline": own }).to_string(),
    );
    assert_eq!(status, StatusCode::OK, "{reply}");

    site.process_autopilot_events(std::slice::from_ref(&failed), std::slice::from_ref(&pr));
    let done = stepped(&site, 12);
    assert_eq!(done["autopilot"], "fixFailingCi", "{done}");
    assert_eq!(done["autopilotEnd"], serde_json::json!({ "state": "done" }));

    let id = done["id"].as_str().unwrap();
    let record = settled(&site, &nudges, id);
    assert_ne!(record["tip"], head.as_str(), "{record}");
    assert_eq!(
        record["pullRequest"]["lastPushed"], record["tip"],
        "{record}"
    );
    assert_eq!(on_remote(), record["tip"].as_str().unwrap());
    assert_eq!(
        git_out(&bare, &["rev-parse", "refs/heads/feature/fix~1"]),
        head,
        "a fast-forward of the branch"
    );
    assert_eq!(opened(&gh), 0, "{}", calls(&gh));
    assert_eq!(
        history(&site)[0],
        (
            "pushedFix".to_owned(),
            "Pushed the fix to the pull request".to_owned()
        )
    );
}

/// A fix that changes a workflow is not pushed before the engineer read it, and is theirs to push.
#[test]
fn a_fix_that_changes_a_workflow_asks_before_it_is_pushed() {
    let (repo, site, nudges, gh, bare) = published("finish-autopilot-fix-asks", "pipeline-checks");
    let (mut pr, failed) = failing_pull_request(&repo, &site, &gh);
    pr.title = "Speed up the workflow".to_owned();
    let on_remote = || git_out(&bare, &["rev-parse", "refs/heads/feature/fix"]);
    let head = on_remote();

    site.process_autopilot_events(std::slice::from_ref(&failed), std::slice::from_ref(&pr));
    let done = stepped(&site, 12);
    assert_eq!(done["autopilotEnd"]["state"], "asks", "{done}");
    assert_eq!(on_remote(), head, "nothing was pushed");

    let id = done["id"].as_str().unwrap();
    assert_eq!(ask(&site, "pr/push", id).0, StatusCode::OK);
    let record = settled(&site, &nudges, id);
    assert_eq!(on_remote(), record["tip"].as_str().unwrap());
    assert_answered(&site, 12);
}

/// The pull request's branch moved on the remote since the fix started from it: the push is
/// refused as the Push button's is, never forced, and not tried again.
#[test]
fn a_fix_the_remote_refuses_is_not_forced_and_says_why() {
    let (repo, site, nudges, gh, bare) = published("finish-autopilot-refused", "pipeline-checks");
    let (pr, failed) = failing_pull_request(&repo, &site, &gh);

    // Pushed to from elsewhere, and `gh` still gives the head before that.
    repo.write("elsewhere.txt", "elsewhere\n");
    repo.commit();
    repo.git(&["push", "--quiet", "origin", "HEAD:refs/heads/feature/fix"]);

    let moved = git_out(&bare, &["rev-parse", "refs/heads/feature/fix"]);
    assert_ne!(Some(&moved), pr.head_oid.as_ref());

    site.process_autopilot_events(std::slice::from_ref(&failed), std::slice::from_ref(&pr));
    let done = stepped(&site, 12);
    let id = done["id"].as_str().unwrap();

    assert_eq!(done["autopilotEnd"]["state"], "failed", "{done}");
    let why = done["autopilotEnd"]["why"].as_str().unwrap().to_owned();
    assert_eq!(
        why,
        "the pull request's branch changed or was deleted on GitHub since Postil last pushed to it; nothing was pushed"
    );
    assert_eq!(
        git_out(&bare, &["rev-parse", "refs/heads/feature/fix"]),
        moved,
        "the remote's branch is as it was"
    );

    let record = settled(&site, &nudges, id);
    assert_eq!(record["pullRequestWork"]["error"], why.as_str(), "{record}");
    assert_ne!(
        record["pullRequest"]["lastPushed"], record["tip"],
        "{record}"
    );
    assert_eq!(
        history(&site)[0],
        (
            "failed".to_owned(),
            format!("Could not push the fix: {why}")
        )
    );

    // The event again, at the same head, fixes nothing a second time and pushes nothing.
    site.process_autopilot_events(&[failed], &[pr]);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(history(&site).len(), 2, "{:?}", history(&site));
    assert_eq!(pipeline(&site, id)["autopilotEnd"]["why"], why.as_str());
}

/// The pull request was merged while its fix ran, and GitHub deleted its branch: the push
/// is refused, and the branch is not made again.
#[test]
fn a_fix_of_a_pull_request_whose_branch_is_gone_is_not_pushed() {
    let (repo, site, _nudges, gh, bare) = published("finish-autopilot-gone", "pipeline-checks");
    let (pr, failed) = failing_pull_request(&repo, &site, &gh);

    git_out(&bare, &["branch", "--quiet", "-D", "feature/fix"]);

    site.process_autopilot_events(std::slice::from_ref(&failed), std::slice::from_ref(&pr));
    let done = stepped(&site, 12);
    assert_eq!(done["autopilotEnd"]["state"], "failed", "{done}");
    assert_eq!(
        done["autopilotEnd"]["why"],
        "the pull request's branch changed or was deleted on GitHub since Postil last pushed to it; nothing was pushed",
        "said in words, as for a branch that moved"
    );

    let branches = git_out(&bare, &["branch", "--list", "feature/fix"]);
    assert!(branches.trim().is_empty(), "made again: {branches}");
}

/// Autopilot asks for the quota again before each next stage of what it launched: over the limit,
/// the stage does not start and says why, and the engineer's Retry starts it.
#[test]
fn autopilot_starts_no_next_stage_over_the_quota_and_a_retry_does() {
    let (repo, site, nudges, _gh, _bare) = published("finish-quota-between", "pipeline-pr");
    let over = |_: &str| Some("not started: over the quota".to_owned());
    site.runner().unwrap().set_quota_check(Arc::new(over));

    enable_autopilot(&site, &[]);
    let mut settings = get_json(&site, SETTINGS)["settings"].clone();
    settings["autopilot"]["autoPlanHighPriorityIssues"] = serde_json::json!(true);
    let (status, reply) = save(&site, &settings.to_string());
    assert_eq!(status, StatusCode::OK, "{reply}");

    let path = repo.root.to_string_lossy().into_owned();
    let mut item = sample_auto_issue(&path, 5, "Split the lock");
    item.labels.clear();
    item.priority = crate::hub::Priority::P0;
    site.hub.seed_snapshot(&path, vec![item.clone()]);
    let event = sample_opened_event("ev-quota", &item);
    site.process_autopilot_events(&[event], &[item]);
    let list = get_json(&site, "postil://localhost/api/pipelines");
    let id = list[0]["id"].as_str().unwrap().to_owned();
    let failed = super::pipeline::wait_for_pipeline(&site, &nudges, &id, "failed");
    assert_eq!(failed["stages"][0]["status"], "completed", "{failed}");
    assert_eq!(
        failed["stages"][1]["error"], "not started: over the quota",
        "{failed}"
    );
    assert!(failed["stages"][1]["runId"].is_null(), "{failed}");

    let retry = serde_json::json!({ "pipeline": id }).to_string();
    let (status, body) = post(&site, "postil://localhost/api/lane/retry", &retry);
    assert_eq!(status, StatusCode::OK, "{body}");
    let retried: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(retried["stages"][1]["runId"].is_string(), "{retried}");
    site.shutdown();
}

/// The engineer's check of pipeline `id`'s work once it is over.
fn own_check(site: &Site, id: &str) -> serde_json::Value {
    let deadline = Instant::now() + 3 * WAIT;
    loop {
        let check = pipeline(site, id)["ownCheck"].clone();
        if !check.is_null() && check["state"] != "underWay" {
            return check;
        }

        assert!(Instant::now() < deadline, "the check never ended: {check}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The folders of the worktrees of `repo`'s threads, and of the copies its checks run in.
fn worktrees(repo: &TempRepo) -> Vec<String> {
    let list = git_out(&repo.root, &["worktree", "list", "--porcelain"]);

    list.lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .filter_map(|path| path.rsplit('/').next())
        .map(str::to_owned)
        .collect()
}

/// A check that ends its own process group did not pass, and is told how to stop doing that.
#[test]
fn a_check_ended_by_its_own_signal_says_so() {
    let (repo, site, nudges, _gh, _bare) = published("finish-own-signal", "pipeline-pr");

    set_check(&site, &repo, "kill 0; sleep 20");
    let id = start(&site, &issue("easy", 63, false));
    wait_for_pipeline(&site, &nudges, &id, "completed");
    let check = own_check(&site, &id);
    assert_eq!(check["state"], "failed", "{check}");
    let why = check["why"].as_str().unwrap();
    assert!(
        why.starts_with("your check `kill 0; sleep 20` ended its own process group before"),
        "{why}"
    );
}

/// An engineer's own pipeline is checked too once it completes: how that went is told, a failure
/// with its reason, and Open PR opens the work whatever it says. The check runs in a copy of the
/// work, so what it leaves is not in the way.
#[test]
fn your_own_pipeline_is_checked_once_it_completes_and_opens_whatever_the_check_said() {
    let (repo, site, nudges, gh, _bare) = published("finish-own-check", "pipeline-pr");

    set_check(&site, &repo, "test -f a.txt");
    let id = start(&site, &issue("easy", 61, false));
    wait_for_pipeline(&site, &nudges, &id, "completed");
    let passed = own_check(&site, &id);
    let tip = thread_record(&repo, &id)["tip"].clone();
    let expected =
        serde_json::json!({ "state": "passed", "command": "test -f a.txt", "commit": tip });
    assert_eq!(passed, expected);

    let command = "echo left > a.txt; echo left > new.txt; echo 2 broke; exit 3";
    set_check(&site, &repo, command);
    let id = start(&site, &issue("easy", 62, false));
    wait_for_pipeline(&site, &nudges, &id, "completed");
    let failed = own_check(&site, &id);
    assert_eq!(failed["state"], "failed", "{failed}");
    assert_eq!(
        failed["why"],
        format!("your check `{command}` failed (exit 3): 2 broke")
    );
    assert!(pipeline(&site, &id)["autopilotEnd"].is_null());

    assert_eq!(ask(&site, "pr", &id).0, StatusCode::OK);
    let record = settled(&site, &nudges, &id);
    assert!(!record["pullRequest"].is_null(), "{record}");
    assert_eq!(opened(&gh), 1, "{}", calls(&gh));

    let left = worktrees(&repo);
    assert!(
        !left.iter().any(|name| name.contains("-check-")),
        "{left:?}"
    );
}

/// A check of the engineer's own work holds nothing up: Open PR goes on beside it, and ending the
/// thread stops it, with what it started.
#[test]
fn a_check_of_your_own_work_goes_on_beside_what_you_do_and_ends_with_its_thread() {
    let (repo, site, nudges, gh, _bare) = published("finish-own-check-beside", "pipeline-pr");
    let (mark, late) = (repo.home().join("mark"), repo.home().join("late"));
    let slow = format!(
        "echo left > new.txt; (sleep 3; touch '{}') & touch '{}'; sleep 60",
        late.display(),
        mark.display()
    );
    set_check(&site, &repo, &slow);

    let id = start(&site, &issue("easy", 61, false));
    wait_for_pipeline(&site, &nudges, &id, "completed");
    let deadline = Instant::now() + 3 * WAIT;
    while !mark.exists() {
        assert!(Instant::now() < deadline, "the check never ran");
        std::thread::sleep(Duration::from_millis(20));
    }

    let started = Instant::now();
    assert_eq!(ask(&site, "pr", &id).0, StatusCode::OK);
    settled(&site, &nudges, &id);
    assert_eq!(opened(&gh), 1, "{}", calls(&gh));
    assert_eq!(pipeline(&site, &id)["ownCheck"]["state"], "underWay");

    // An ending that is refused leaves the thread, and its check.
    let path = super::threads::thread(&site, &id)["path"].clone();
    let mine = Path::new(path.as_str().unwrap()).join("mine.txt");
    fs::write(&mine, "mine\n").unwrap();
    let (status, body) = super::threads::end(&site, "discard", &id);
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(pipeline(&site, &id)["ownCheck"]["state"], "underWay");
    fs::remove_file(&mine).unwrap();

    let (status, body) = super::threads::end(&site, "discard", &id);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(own_check(&site, &id)["state"], "stopped");

    std::thread::sleep(Duration::from_millis(3300).saturating_sub(started.elapsed()));
    assert!(!late.exists(), "what the check started outlived it");
}

/// Short of disk, the check would take the room the engineer's next run needs: it says so instead.
#[test]
fn a_check_of_your_own_work_does_not_run_while_the_disk_is_short() {
    let (repo, site, nudges, _gh, _bare) = published("finish-own-check-disk", "pipeline");
    let mark = repo.home().join("mark");
    set_check(&site, &repo, &format!("touch '{}'", mark.display()));
    // Room for the thread's own worktree, and none once it is made.
    let groups = repo.home().join("worktrees");
    let made = move || {
        let mut found = fs::read_dir(&groups).into_iter().flatten().flatten();
        found.any(|group| group.path().join("r1").exists())
    };
    site.runner().unwrap().set_test_disk(TestDisk {
        free_space: Some(Box::new(move || if made() { FLOOR - 1 } else { FLOOR })),
        ..TestDisk::default()
    });

    let id = start(&site, &issue("easy", 62, false));
    wait_for_pipeline(&site, &nudges, &id, "completed");
    let check = own_check(&site, &id);
    assert_eq!(check["state"], "failed", "{check}");
    let why = check["why"].as_str().unwrap();
    assert!(why.contains("did not run: 19 GB is free"), "{why}");
    assert!(!mark.exists());
}

/// Work Autopilot leaves to the engineer before its own check is theirs, and is checked as their
/// own pipeline's is.
#[test]
fn work_autopilot_leaves_to_you_is_checked_too() {
    let (repo, site, _nudges, gh, _bare) = published("finish-own-check-left", "pipeline");
    let done = built_by_autopilot(&site, &repo, 5);
    assert_eq!(done["autopilotEnd"]["state"], "left", "{done}");

    assert_eq!(
        own_check(&site, done["id"].as_str().unwrap())["state"],
        "passed"
    );
    assert_eq!(opened(&gh), 0, "{}", calls(&gh));
}
