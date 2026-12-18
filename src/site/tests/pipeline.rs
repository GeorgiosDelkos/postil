//! Lane pipelines (`run/pipeline.rs`) through `/api/lane/*`, `/api/pipelines` and
//! `/api/pr/submit-review`: requests refused as the page could send them, the Plan Gate's
//! revise and discard, a stop and a retry, and a pull request's review from its diff to its
//! submission, through a fake `gh` first on the search path. The fake writes its arguments to
//! `calls` beside it, a review's body to `body`, prints a diff for `pr diff`, and fails while a
//! `fail` file is there; `pr view` gives the head in `head`, its branch in `branch`, and
//! whether it is a fork's as `fork` says.

use super::*;

const PIPELINES: &str = "postil://localhost/api/pipelines";
const LANE_START: &str = "postil://localhost/api/lane/start";
const LANE_APPROVE: &str = "postil://localhost/api/lane/gate/approve";
const LANE_REVISE: &str = "postil://localhost/api/lane/gate/revise";
const LANE_DISCARD: &str = "postil://localhost/api/lane/gate/discard";
const LANE_RETRY: &str = "postil://localhost/api/lane/retry";
const SUBMIT_REVIEW: &str = "postil://localhost/api/pr/submit-review";

const FAKE_GH: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/calls"
if [ -f "$dir/fail" ]; then
  echo "gh: not logged in to github.com" >&2
  exit 1
fi
case "$1 $2" in
"pr diff")
  if [ -f "$dir/diff" ]; then cat "$dir/diff"; exit 0; fi
  printf 'diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-a\n+b\n' ;;
"pr view") printf '{"number":12,"title":"Make a say b","headRefOid":"%s","headRefName":"%s","isCrossRepository":%s}\n' \
  "$(cat "$dir/head" 2>/dev/null)" "$(cat "$dir/branch" 2>/dev/null)" "$(cat "$dir/fork" 2>/dev/null || echo false)" ;;
"repo view") echo https://github.com/org/repo ;;
"api repos/org/repo/pulls/12/comments") echo '[]' ;;
"pr review") cat > "$dir/body" ;;
esac
"#;

/// Pipeline `id` as `/api/pipelines` lists it.
fn pipeline(site: &Site, id: &str) -> serde_json::Value {
    let list = get_json(site, PIPELINES);
    list.as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == id)
        .unwrap_or_else(|| panic!("no pipeline {id}: {list}"))
        .clone()
}

/// Waits, nudge by nudge, until pipeline `id` is in `status`, and returns it.
fn wait_for_pipeline(
    site: &Site,
    nudges: &mpsc::Receiver<()>,
    id: &str,
    status: &str,
) -> serde_json::Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let found = pipeline(site, id);
        if found["status"] == status {
            return found;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "pipeline {id} never got {status}: {found}");
        let _ = nudges
            .recv_timeout(left.min(Duration::from_millis(200)))
            .ok();
    }
}

/// Starts a pipeline from `request` and returns its id.
fn start(site: &Site, request: &serde_json::Value) -> String {
    let (status, body) = post(site, LANE_START, &request.to_string());
    assert_eq!(status, StatusCode::OK, "{body}");
    let started: serde_json::Value = serde_json::from_str(&body).unwrap();
    started["id"].as_str().unwrap().to_owned()
}

/// A request for the `lane` lane on issue `number`.
fn issue(lane: &str, number: u64, human_gate: bool) -> serde_json::Value {
    serde_json::json!({
        "lane": lane,
        "kind": "issue",
        "number": number,
        "title": "Split the slot lock",
        "body": "Runs wait on each other.",
        "humanGate": human_gate,
    })
}

/// A site on `repo` whose agent is the fake agent in `scenario`, and whose search path is
/// `dirs` and then this process's PATH (for `node`, and `git`).
pub(super) fn site_with(
    repo: &TempRepo,
    scenario: &str,
    dirs: &[PathBuf],
) -> (Site, mpsc::Receiver<()>) {
    repo.commit();
    let mut dirs = dirs.to_vec();
    dirs.extend(std::env::split_paths(
        &std::env::var_os("PATH").expect("PATH is set"),
    ));
    let path = std::env::join_paths(dirs).unwrap();
    let (sender, nudges) = mpsc::channel();
    let site = Site::new(
        Some(&repo.config()),
        Some(&repo.home()),
        None,
        Scanner::new(move || path.clone()),
        run_nudges(sender),
    );
    site.open(Repo::open(&repo.root).unwrap(), LiveRun::Stop)
        .unwrap();
    set_agents(&site, &[("Fake", &fake_agent(scenario))], "Fake");
    (site, nudges)
}

/// The folder of a fake `gh`, in the site's home folder, which the repository's drop removes.
fn fake_gh(repo: &TempRepo) -> PathBuf {
    let gh = repo.home().join("test-gh");
    fs::create_dir_all(&gh).unwrap();
    fs::write(gh.join("gh"), FAKE_GH).unwrap();
    fs::set_permissions(gh.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();
    gh
}

#[test]
fn lane_requests_the_page_could_get_wrong_are_refused() {
    let repo = TempRepo::new("lane-refused");
    repo.write("a.txt", "a\n");
    let (site, _nudges) = run_site(&repo, "pipeline");

    for uri in [
        LANE_START,
        LANE_APPROVE,
        LANE_REVISE,
        LANE_DISCARD,
        LANE_RETRY,
        SUBMIT_REVIEW,
    ] {
        let (status, body) = get(&site, uri);
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{uri}: {body}");
    }
    let (status, _) = post(&site, PIPELINES, "{}");
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    let mut blank = issue("easy", 1, false);
    blank["title"] = serde_json::json!("   ");
    let mut unknown = issue("easy", 1, false);
    unknown["colour"] = serde_json::json!("red");
    for request in [blank, unknown] {
        let (status, body) = post(&site, LANE_START, &request.to_string());
        assert_eq!(status, StatusCode::BAD_REQUEST, "{request}: {body}");
    }

    let missing = serde_json::json!({ "pipeline": "R404" }).to_string();
    let revise = serde_json::json!({ "pipeline": "R404", "feedback": "more" }).to_string();
    let blank_feedback = serde_json::json!({ "pipeline": "R404", "feedback": " " }).to_string();
    for (uri, body, expected) in [
        (LANE_APPROVE, &missing, StatusCode::NOT_FOUND),
        (LANE_RETRY, &missing, StatusCode::NOT_FOUND),
        (LANE_REVISE, &revise, StatusCode::NOT_FOUND),
        (LANE_REVISE, &blank_feedback, StatusCode::BAD_REQUEST),
        (
            LANE_APPROVE,
            &"not json".to_owned(),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let (status, reply) = post(&site, uri, body);
        assert_eq!(status, expected, "{uri} {body}: {reply}");
    }
    assert_eq!(get_json(&site, PIPELINES), serde_json::json!([]));
}

#[test]
fn revising_a_plan_gate_plans_again_with_the_feedback_and_gates_again() {
    let repo = TempRepo::new("lane-revise");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "pipeline");
    let id = start(&site, &issue("hard", 31, true));
    let gated = wait_for_pipeline(&site, &nudges, &id, "awaitingGate");
    // No run, but a pipeline under way: its project is not closed to make room.
    let runner = site.runner().unwrap();
    assert!(runner.has_active_pipeline(), "a gate waiting is active");
    let first_runs: Vec<serde_json::Value> = gated["stages"].as_array().unwrap()[..2]
        .iter()
        .map(|stage| stage["runId"].clone())
        .collect();
    // Only planning has run, so no run is yet the pipeline's implementation.
    assert!(gated["implementRunId"].is_null(), "{gated}");

    // One pipeline per issue while it waits at its gate, and the gate is no stage to retry.
    let (status, body) = post(&site, LANE_START, &issue("easy", 31, false).to_string());
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("awaiting plan approval"), "{body}");
    let retry = serde_json::json!({ "pipeline": id }).to_string();
    let (status, body) = post(&site, LANE_RETRY, &retry);
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    let revise = serde_json::json!({ "pipeline": id, "feedback": "Take smaller steps." });
    let (status, body) = post(&site, LANE_REVISE, &revise.to_string());
    assert_eq!(status, StatusCode::OK, "{body}");
    let revised: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(revised["status"], "running");
    assert_eq!(revised["currentStage"], 0);
    assert!(revised["plan"].is_null() && revised["planJudge"].is_null());
    let history = revised["historyRunIds"].as_array().unwrap();
    for run in &first_runs {
        assert!(history.contains(run), "{run} kept: {revised}");
    }

    let again = wait_for_pipeline(&site, &nudges, &id, "awaitingGate");
    // The planner got the feedback: the fake agent's reply quotes its prompt.
    let reply = again["planReply"].as_str().unwrap();
    assert!(reply.contains("Take smaller steps."), "{reply}");
    let stages = again["stages"].as_array().unwrap();
    assert!(!first_runs.contains(&stages[0]["runId"]), "{again}");
    assert_eq!(stages[1]["status"], "completed");
    assert_eq!(stages[2]["status"], "pending");
}

#[test]
fn discarding_a_plan_gate_stops_the_pipeline_for_good() {
    let repo = TempRepo::new("lane-discard");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "pipeline");
    let id = start(&site, &issue("hard", 32, true));
    wait_for_pipeline(&site, &nudges, &id, "awaitingGate");

    // Named by its repository, as the Hub sends it: the open project's runner discards it.
    let named = serde_json::json!({ "pipeline": id, "repo": repo.root }).to_string();
    let (status, body) = post(&site, LANE_DISCARD, &named);
    assert_eq!(status, StatusCode::OK, "{body}");
    let stopped = pipeline(&site, &id);
    assert_eq!(stopped["status"], "stopped");
    assert_eq!(stopped["stages"][1]["status"], "completed");

    let approve = serde_json::json!({ "pipeline": id }).to_string();
    let (status, body) = post(&site, LANE_APPROVE, &approve);
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    // Its thread went with the gate, so a retry cannot start, and leaves it as it was.
    let discard = serde_json::json!({ "pipeline": id }).to_string();
    let (status, body) = post(&site, LANE_RETRY, &discard);
    assert_ne!(status, StatusCode::OK, "{body}");
    assert_eq!(pipeline(&site, &id), stopped);

    // The issue is free for a new pipeline.
    let next = start(&site, &issue("easy", 32, false));
    assert_ne!(next, id);
}

/// A gate's discard names a pipeline. A thread of the engineer's own notes is no pipeline's:
/// a discard that names its id is refused, and the thread is left open.
#[test]
fn a_gate_s_discard_that_names_no_pipeline_leaves_the_thread_of_that_id() {
    let repo = TempRepo::new("lane-discard-no-pipeline");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "pipeline");
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    let run = wait_for(&site, &nudges, "ended");
    let id = run["id"].as_str().unwrap();
    assert_eq!(super::threads::thread(&site, id)["state"], "open");

    for named in [
        serde_json::json!({ "pipeline": id }),
        serde_json::json!({ "pipeline": id, "repo": repo.root }),
    ] {
        let (status, body) = post(&site, LANE_DISCARD, &named.to_string());
        assert_eq!(status, StatusCode::NOT_FOUND, "{named}: {body}");
    }
    assert_eq!(super::threads::thread(&site, id)["state"], "open");
}

/// The Hub shows each item's pipeline, so a pipeline's change is a change of the Hub's, in a
/// project kept in the background too, of which the page reads nothing else. A run's parts
/// are not: a page with the Hub hidden would read its badge for each.
#[test]
fn a_pipeline_s_change_in_the_background_nudges_the_hub_and_a_run_s_parts_do_not() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let open = TempRepo::new("lane-hub-nudge-open");
    open.write("a.txt", "a\n");
    let background = TempRepo::new("lane-hub-nudge-background");
    background.write("b.txt", "b\n");
    background.commit();
    let (sender, nudges) = mpsc::channel();
    let hubs = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&hubs);
    let signals = Signals {
        hub: Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }),
        ..run_nudges(sender)
    };
    let site = agent_site(&open, "pipeline", signals);

    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");
    assert_eq!(
        hubs.load(Ordering::SeqCst),
        0,
        "a run is no change of the Hub"
    );

    let runner = site.runner_for_repo(&background.root).unwrap();
    let request = serde_json::from_value(issue("hard", 32, true)).unwrap();
    let id = runner
        .start_pipeline(request, &site.current_settings())
        .unwrap()
        .id;
    assert!(hubs.load(Ordering::SeqCst) > 0, "a pipeline started");
    let deadline = Instant::now() + WAIT;
    while runner.pipeline(&id).unwrap().status != crate::run::pipeline::PipelineStatus::AwaitingGate
    {
        assert!(Instant::now() < deadline, "{:?}", runner.pipeline(&id));
        std::thread::sleep(Duration::from_millis(50));
    }
    let at_gate = hubs.load(Ordering::SeqCst);

    let named = serde_json::json!({ "pipeline": id, "repo": background.root }).to_string();
    let (status, body) = post(&site, LANE_DISCARD, &named);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        hubs.load(Ordering::SeqCst) > at_gate,
        "the gate was discarded"
    );
    site.shutdown();
}

/// A read-only stage that edits fails the pipeline, and the stage says why: the run's notice
/// of what was put back, not a bare "did not complete".
#[test]
fn a_read_only_stage_that_edits_fails_with_what_was_put_back() {
    let repo = TempRepo::new("lane-planner-edits");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "pipeline-planner-edits");
    let id = start(&site, &issue("hard", 34, true));
    let failed = wait_for_pipeline(&site, &nudges, &id, "failed");
    let error = failed["stages"][0]["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("the agent changed files, though it may only read"),
        "{failed}"
    );
}

/// A stage whose agent fails says why in the agent's words.
#[test]
fn a_stage_the_agent_fails_says_what_the_agent_said() {
    let repo = TempRepo::new("lane-agent-fails");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "refuse-prompt");
    let id = start(&site, &issue("hard", 35, true));
    let failed = wait_for_pipeline(&site, &nudges, &id, "failed");
    let error = failed["stages"][0]["error"].as_str().unwrap_or_default();
    assert!(error.contains("model overloaded"), "{failed}");
}

#[test]
fn stopping_a_pipeline_s_run_stops_the_pipeline_and_a_retry_runs_the_stage_again() {
    let repo = TempRepo::new("lane-stop-retry");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "cancel");
    let id = start(&site, &issue("easy", 33, false));
    let first = wait_for(&site, &nudges, "waiting");

    let (status, body) = stop(&site);
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_for(&site, &nudges, "ended");
    let stopped = pipeline(&site, &id);
    assert_eq!(stopped["status"], "stopped");
    assert_eq!(stopped["stages"][0]["status"], "failed");
    assert_eq!(stopped["stages"][0]["error"], "stopped by engineer");

    let retry = serde_json::json!({ "pipeline": id }).to_string();
    let (status, body) = post(&site, LANE_RETRY, &retry);
    assert_eq!(status, StatusCode::OK, "{body}");
    let retried: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(retried["status"], "running");
    assert!(retried["stages"][0]["error"].is_null(), "{retried}");
    assert!(
        retried["historyRunIds"]
            .as_array()
            .unwrap()
            .contains(&first["id"]),
        "{retried}"
    );
    // A second retry while it runs is refused.
    let (status, body) = post(&site, LANE_RETRY, &retry);
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    let second = wait_for(&site, &nudges, "waiting");
    assert_ne!(second["id"], first["id"]);
    assert_eq!(pipeline(&site, &id)["stages"][0]["runId"], second["id"]);
    let (status, body) = stop(&site);
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_for(&site, &nudges, "ended");
    assert_eq!(pipeline(&site, &id)["status"], "stopped");
}

/// Postil merges on GitHub and leaves the engineer's branch where it is: the next issue's
/// pipeline and the next plan work on what was merged all the same, and their checkout stays as
/// it was.
#[test]
fn a_pipeline_and_a_plan_start_from_what_was_merged_since_the_last_pull() {
    let repo = TempRepo::new("lane-issue-merged");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "pipeline");
    let branch = git_out(&repo.root, &["branch", "--show-current"]);
    let remote = repo.home().join("remote.git");
    let url = remote.to_str().unwrap();
    git_out(&repo.root, &["init", "--quiet", "--bare", url]);
    git_out(&repo.root, &["remote", "add", "origin", url]);
    repo.write("merged.txt", "merged\n");
    repo.commit();
    let merged = git_out(&repo.root, &["rev-parse", "HEAD"]);
    git_out(&repo.root, &["push", "--quiet", "origin", &branch]);
    git_out(&repo.root, &["reset", "--quiet", "--hard", "HEAD~1"]);
    let pulled = git_out(&repo.root, &["rev-parse", "HEAD"]);

    let id = start(&site, &issue("hard", 35, true));
    wait_for_pipeline(&site, &nudges, &id, "awaitingGate");
    let threads = crate::thread::all(&Repo::open(&repo.root).unwrap()).unwrap();
    assert_eq!(threads.len(), 1, "{threads:?}");
    assert_eq!(threads[0].fork, merged);

    let plan = serde_json::json!({
        "repoPath": repo.root, "repoName": "repo", "title": "Next", "goal": "What comes next"
    });
    let (status, body) = post(&site, "postil://localhost/api/plans", &plan.to_string());
    assert_eq!(status, StatusCode::OK, "{body}");
    let plan: serde_json::Value = serde_json::from_str(&body).unwrap();
    let turn = serde_json::json!({ "id": plan["id"], "prompt": "Draft it" }).to_string();
    // Not committed: the checkout has it, the plan's worktree does not.
    repo.write("draft.txt", "draft\n");
    let (status, body) = post(&site, "postil://localhost/api/plans/turn", &turn);
    assert_eq!(status, StatusCode::OK, "{body}");
    // The planner is told of the files it will find: those of the commit it starts from.
    let turned: serde_json::Value = serde_json::from_str(&body).unwrap();
    let run = turned["activeRunId"].as_str().unwrap();
    let run = get_json(&site, &format!("{RUN}?id={run}"));
    let prompt = run["prompt"].as_str().unwrap();
    assert!(prompt.contains("- `a.txt`\n- `merged.txt`\n"), "{prompt}");
    assert!(!prompt.contains("draft.txt"), "{prompt}");
    let threads = crate::thread::all(&Repo::open(&repo.root).unwrap()).unwrap();
    assert_eq!(threads.len(), 2, "{threads:?}");
    assert!(threads.iter().all(|thread| thread.fork == merged));
    assert_eq!(git_out(&repo.root, &["rev-parse", "HEAD"]), pulled);
    site.shutdown();
}

/// On a branch with no commit there is nothing to cut the plan's worktree from: the turn is
/// refused as it was before its prompt listed a commit's files, and no run is left on the plan.
#[test]
fn a_plan_turn_on_a_branch_with_no_commit_is_refused_and_leaves_no_run() {
    let repo = TempRepo::new("plan-no-commit");
    repo.write("a.txt", "a\n");
    let (site, _nudges) = run_site(&repo, "plain");
    repo.git(&["checkout", "--quiet", "--orphan", "fresh"]);
    let plan = serde_json::json!({
        "repoPath": repo.root, "repoName": "repo", "title": "Next", "goal": "What comes next"
    });
    let (status, body) = post(&site, "postil://localhost/api/plans", &plan.to_string());
    assert_eq!(status, StatusCode::OK, "{body}");
    let plan: serde_json::Value = serde_json::from_str(&body).unwrap();
    let turn = serde_json::json!({ "id": plan["id"], "prompt": "Draft it" }).to_string();
    let (status, body) = post(&site, "postil://localhost/api/plans/turn", &turn);
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("no commit yet"), "{body}");
    let plans = get_json(&site, "postil://localhost/api/plans");
    assert!(plans["plans"][0]["activeRunId"].is_null(), "{plans}");
    site.shutdown();
}

/// The Hub's head is older than the pull request's (pushed to since the sync): the review is
/// of the head fetched as the diff is, not of the one the Hub had.
#[test]
fn a_pr_review_reviews_the_head_fetched_with_its_diff_not_the_hub_s() {
    let repo = TempRepo::new("lane-pr-moved");
    repo.write("a.txt", "a\n");
    repo.commit();
    let synced = git_out(&repo.root, &["rev-parse", "HEAD"]);
    let remote = repo.home().join("remote.git");
    git_out(
        &repo.root,
        &["init", "--quiet", "--bare", remote.to_str().unwrap()],
    );
    git_out(
        &repo.root,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git_out(&repo.root, &["checkout", "--quiet", "-b", "moved"]);
    repo.write("a.txt", "a\nb\n");
    repo.commit();
    let pushed = git_out(&repo.root, &["rev-parse", "HEAD"]);
    git_out(
        &repo.root,
        &["push", "--quiet", "origin", "HEAD:refs/pull/12/head"],
    );
    git_out(&repo.root, &["checkout", "--quiet", "-"]);

    let gh = fake_gh(&repo);
    let (site, nudges) = site_with(&repo, "pipeline", std::slice::from_ref(&gh));
    let request = serde_json::json!({
        "lane": "easy",
        "kind": "pullRequest",
        "number": 12,
        "title": "Make a say b",
        "headOid": synced,
    });
    let id = start(&site, &request);
    let done = wait_for_pipeline(&site, &nudges, &id, "completed");
    assert_eq!(done["headOid"], pushed.as_str(), "{done}");
}

/// The default remote's PR #12 is not always the one `gh` reads the diff of (a fork's own PR
/// of the same number): its head counts only when it is the head `gh` gives. Else the review
/// is of `gh`'s head, when the repository has it, and refused when it does not.
#[test]
fn a_pr_review_takes_the_head_gh_gives_not_another_remote_s_pull_request() {
    let repo = TempRepo::new("lane-pr-other-remote");
    repo.write("a.txt", "a\n");
    repo.commit();
    let gh_head = git_out(&repo.root, &["rev-parse", "HEAD"]);
    let remote = repo.home().join("remote.git");
    git_out(
        &repo.root,
        &["init", "--quiet", "--bare", remote.to_str().unwrap()],
    );
    git_out(
        &repo.root,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    // The remote's own pull request #12, another commit.
    git_out(&repo.root, &["checkout", "--quiet", "-b", "fork"]);
    repo.write("a.txt", "fork\n");
    repo.commit();
    let fork_head = git_out(&repo.root, &["rev-parse", "HEAD"]);
    git_out(
        &repo.root,
        &["push", "--quiet", "origin", "HEAD:refs/pull/12/head"],
    );
    git_out(&repo.root, &["checkout", "--quiet", "-"]);

    let gh = fake_gh(&repo);
    fs::write(gh.join("head"), &gh_head).unwrap();
    let (site, nudges) = site_with(&repo, "pipeline", std::slice::from_ref(&gh));
    let request = serde_json::json!({
        "lane": "easy",
        "kind": "pullRequest",
        "number": 12,
        "title": "Make a say b",
    });
    let id = start(&site, &request);
    let done = wait_for_pipeline(&site, &nudges, &id, "completed");
    assert_eq!(done["headOid"], gh_head.as_str(), "{done}");
    assert_ne!(done["headOid"], fork_head.as_str());

    // `gh`'s head is in neither: refused, rather than reviewed at the remote's.
    fs::write(gh.join("head"), "1234567890123456789012345678901234567890").unwrap();
    let (status, body) = post(&site, LANE_START, &request.to_string());
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("which the default remote did not give"),
        "{body}"
    );
}

/// A CI failure read at an older head than the run starts from (pushed to since) is let go:
/// the failure may be gone, and the agent would be sent after it.
#[test]
fn a_ci_failure_read_at_another_head_than_the_run_starts_from_is_let_go() {
    let repo = TempRepo::new("lane-ci-context-head");
    repo.write("a.txt", "a\n");
    repo.commit();
    let head = git_out(&repo.root, &["rev-parse", "HEAD"]);
    let gh = fake_gh(&repo);
    fs::write(gh.join("head"), &head).unwrap();
    let (site, nudges) = site_with(&repo, "pipeline", std::slice::from_ref(&gh));
    let runner = site.runner().unwrap();
    let settings = site.current_settings();
    let started = |read_at: &str| {
        let mut request: crate::run::pipeline::StartPipelineRequest =
            serde_json::from_value(serde_json::json!({
                "lane": "easy",
                "kind": "pullRequest",
                "number": 12,
                "title": "Make a say b",
            }))
            .unwrap();
        request.ci_context = Some("error: boom".to_owned());
        request.ci_context_head = Some(read_at.to_owned());
        let id = runner.start_pipeline(request, &settings).unwrap().id;
        wait_for_pipeline(&site, &nudges, &id, "completed")
    };
    assert_eq!(started(&head)["ciContext"], "error: boom");
    assert!(started("0123456789abcdef").get("ciContext").is_none());
}

/// For review `id` of PR #12, made at `head`: the diff `GET /api/pr/diff` shows.
fn the_diff_shown_is_the_one_the_review_read(site: &Site, gh: &Path, id: &str, head: &str) {
    // The pull request was pushed to since: the page is shown the diff the review read, which its
    // comments are posted against, and the commit it was at; asked for no review, or another PR's,
    // the pull request as it is now.
    fs::write(gh.join("head"), "f00d").unwrap();
    fs::write(
        gh.join("diff"),
        "diff --git a/c.txt b/c.txt\n--- a/c.txt\n+++ b/c.txt\n@@ -1 +1 @@\n-c\n+d\n",
    )
    .unwrap();
    let shown = get_json(
        site,
        &format!("postil://localhost/api/pr/diff?number=12&pipeline={id}"),
    );
    assert_eq!(shown["headOid"], "f00d", "{shown}");
    assert_eq!(shown["reviewedOid"], head, "{shown}");
    assert!(shown["diff"].as_str().unwrap().contains("+b"), "{shown}");
    for query in ["number=12".to_owned(), format!("number=13&pipeline={id}")] {
        let now = get_json(site, &format!("postil://localhost/api/pr/diff?{query}"));
        assert!(now.get("reviewedOid").is_none(), "{query}: {now}");
        assert!(
            now["diff"].as_str().unwrap().contains("+d"),
            "{query}: {now}"
        );
    }
    fs::remove_file(gh.join("diff")).unwrap();
    fs::remove_file(gh.join("head")).unwrap();
}

#[test]
fn a_pr_review_reviews_the_pr_s_head_and_submits_through_gh() {
    let repo = TempRepo::new("lane-pr-review");
    repo.write("a.txt", "a\n");
    let gh = fake_gh(&repo);
    let (site, nudges) = site_with(&repo, "pipeline", std::slice::from_ref(&gh));
    let head = git_out(&repo.root, &["rev-parse", "HEAD"]);
    let request = serde_json::json!({
        "lane": "easy",
        "kind": "pullRequest",
        "number": 12,
        "title": "Make a say b",
        "headOid": head,
    });
    let id = start(&site, &request);
    let done = wait_for_pipeline(&site, &nudges, &id, "completed");
    assert_eq!(done["headOid"], head.as_str());
    assert!(
        done.get("prDiff").is_none(),
        "never sent to the page: {done}"
    );
    assert_eq!(done["stages"][0]["kind"], "reviewPropose");
    let diff = repo.root.join(format!(".git/postil/pipelines/{id}.diff"));
    assert!(
        fs::read_to_string(diff).unwrap().contains("+b"),
        "the diff is kept beside the pipelines"
    );

    the_diff_shown_is_the_one_the_review_read(&site, &gh, &id, &head);

    // Another PR's review cannot borrow this pipeline's commit and diff.
    let mut review = serde_json::json!({
        "pipeline": id,
        "number": 13,
        "verdict": "requestChanges",
        "body": "Needs a test.",
        "comments": [{ "path": "elsewhere.rs", "line": 4, "body": "Not in the diff." }],
    });
    let (status, body) = post(&site, SUBMIT_REVIEW, &review.to_string());
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("is not a review of PR #13"), "{body}");
    // One no longer kept (pruned once finished) is said to be gone.
    let mut pruned = review.clone();
    pruned["pipeline"] = serde_json::json!("R-gone");
    let (status, body) = post(&site, SUBMIT_REVIEW, &pruned.to_string());
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("there is no pipeline \"R-gone\""), "{body}");
    assert!(
        !fs::read_to_string(gh.join("calls"))
            .unwrap()
            .contains("pr review")
    );

    review["number"] = serde_json::json!(12);
    let (status, body) = post(&site, SUBMIT_REVIEW, &review.to_string());
    assert_eq!(status, StatusCode::OK, "{body}");
    let outcome: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(outcome["inlinePosted"], 0);
    assert_eq!(outcome["foldedIntoBody"], 1);
    let calls = fs::read_to_string(gh.join("calls")).unwrap();
    assert!(calls.contains("pr diff 12"), "{calls}");
    assert!(
        calls.contains("pr review 12 --request-changes --body-file -"),
        "{calls}"
    );
    let posted = fs::read_to_string(gh.join("body")).unwrap();
    assert!(
        posted.contains("Needs a test.") && posted.contains("Not in the diff."),
        "{posted}"
    );
    let submitted = &pipeline(&site, &id)["prReviewSubmitted"];
    assert_eq!(submitted["verdict"], "requestChanges");
    assert_eq!(submitted["commentsCount"], 1);

    // Posted again only from a page that showed it posted.
    review["verdict"] = serde_json::json!("approve");
    let (status, body) = post(&site, SUBMIT_REVIEW, &review.to_string());
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    review["lastSubmittedAt"] = submitted["submittedAt"].clone();

    // When `gh` fails, the review is not recorded as submitted again.
    fs::write(gh.join("fail"), "").unwrap();
    let (status, body) = post(&site, SUBMIT_REVIEW, &review.to_string());
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(
        pipeline(&site, &id)["prReviewSubmitted"]["verdict"],
        "requestChanges"
    );

    // Posted, but the record of it not saved: said so with the rest of its outcome, as it
    // would be offered again after a restart and posted twice.
    fs::remove_file(gh.join("fail")).unwrap();
    if !skip_as_root() {
        check_unrecorded_review_on_readonly_dir(&repo, &site, &gh, &review);
    }
}

fn check_unrecorded_review_on_readonly_dir(
    repo: &TempRepo,
    site: &Site,
    gh: &Path,
    review: &serde_json::Value,
) {
    struct ModeGuard<'a>(&'a Path);
    impl Drop for ModeGuard<'_> {
        fn drop(&mut self) {
            drop(fs::set_permissions(
                self.0,
                fs::Permissions::from_mode(0o755),
            ));
        }
    }
    let postil = repo.root.join(".git/postil");
    fs::set_permissions(&postil, fs::Permissions::from_mode(0o555)).unwrap();
    let restore = ModeGuard(&postil);
    let (status, body) = post(site, SUBMIT_REVIEW, &review.to_string());
    drop(restore);
    assert_eq!(status, StatusCode::OK, "{body}");
    let outcome: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(
        outcome["notRecorded"]
            .as_str()
            .is_some_and(|why| why.contains("do not send it again")),
        "{body}"
    );
    assert_eq!(outcome["foldedIntoBody"], 1);
    assert!(
        fs::read_to_string(gh.join("calls"))
            .unwrap()
            .contains("pr review 12 --approve"),
        "it was posted"
    );
}

#[test]
fn a_pr_pipeline_that_cannot_get_its_diff_or_head_starts_nothing_and_holds_nothing() {
    let repo = TempRepo::new("lane-pr-refused");
    repo.write("a.txt", "a\n");
    let gh = fake_gh(&repo);
    let (site, _nudges) = site_with(&repo, "pipeline", std::slice::from_ref(&gh));
    let pr = |head: &str| {
        serde_json::json!({
            "lane": "easy",
            "kind": "pullRequest",
            "number": 14,
            "title": "Make a say b",
            "headOid": head,
        })
        .to_string()
    };

    // A head commit this repository lacks, and no remote to fetch it from.
    let (status, body) = post(&site, LANE_START, &pr(&"0".repeat(40)));
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("PR #14 head commit"), "{body}");

    fs::write(gh.join("fail"), "").unwrap();
    let head = git_out(&repo.root, &["rev-parse", "HEAD"]);
    let (status, body) = post(&site, LANE_START, &pr(&head));
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert!(body.contains("not logged in"), "{body}");
    assert_eq!(get_json(&site, PIPELINES), serde_json::json!([]));

    // Neither left the PR reserved: once gh works, it starts.
    fs::remove_file(gh.join("fail")).unwrap();
    start(&site, &serde_json::from_str(&pr(&head)).unwrap());
}

/// Fix & Ready pushes to the head's branch in this repository: a fork's pull request is
/// refused, and the branch pushed to is the one GitHub names, not the page's.
#[test]
fn a_writable_pr_from_a_fork_is_refused_and_one_here_pushes_to_its_own_branch() {
    let repo = TempRepo::new("lane-writable-fork");
    repo.write("a.txt", "a\n");
    let gh = fake_gh(&repo);
    let (site, _nudges) = site_with(&repo, "pipeline", std::slice::from_ref(&gh));
    let head = git_out(&repo.root, &["rev-parse", "HEAD"]);
    fs::write(gh.join("head"), &head).unwrap();
    fs::write(gh.join("branch"), "feature/fix").unwrap();
    let request = serde_json::json!({
        "lane": "easy",
        "kind": "pullRequest",
        "number": 12,
        "title": "Make a say b",
        "url": "https://github.com/org/repo/pull/12",
        "writablePr": true,
        "headBranch": "main",
        "headOid": head,
    });

    fs::write(gh.join("fork"), "true").unwrap();
    let (status, body) = post(&site, LANE_START, &request.to_string());
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("PR #12 comes from a fork"), "{body}");
    assert_eq!(get_json(&site, PIPELINES), serde_json::json!([]));

    fs::write(gh.join("fork"), "false").unwrap();
    let id = start(&site, &request);
    let threads: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(repo.root.join(".git/postil/threads.json")).unwrap(),
    )
    .unwrap();
    let thread = threads["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|thread| thread["id"] == id)
        .unwrap_or_else(|| panic!("no thread {id}: {threads}"));
    assert_eq!(
        thread["pullRequest"]["targetRef"], "feature/fix",
        "{thread}"
    );
}

/// GitHub named no base branch for the pull request, so its pipeline holds none: nothing can
/// tell the branch pushed to from the one it merges into, and a push says so.
#[test]
fn a_push_for_a_pr_pipeline_that_holds_no_base_branch_is_refused() {
    let repo = TempRepo::new("lane-writable-no-base");
    repo.write("a.txt", "a\n");
    let gh = fake_gh(&repo);
    let (site, nudges) = site_with(&repo, "pipeline", std::slice::from_ref(&gh));
    let head = git_out(&repo.root, &["rev-parse", "HEAD"]);
    fs::write(gh.join("head"), &head).unwrap();
    fs::write(gh.join("branch"), "feature/fix").unwrap();
    let id = start(
        &site,
        &serde_json::json!({
            "lane": "easy",
            "kind": "pullRequest",
            "number": 12,
            "title": "Make a say b",
            "url": "https://github.com/org/repo/pull/12",
            "writablePr": true,
            "headBranch": "feature/fix",
            "headOid": head,
        }),
    );
    let done = wait_for_pipeline(&site, &nudges, &id, "completed");
    assert_eq!(done["baseBranch"], serde_json::Value::Null, "{done}");

    let body = serde_json::json!({ "thread": id }).to_string();
    let (status, reply) = post(&site, "postil://localhost/api/thread/pr/push", &body);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert!(
        reply.contains("its pipeline does not say which branch PR #12 merges into"),
        "{reply}"
    );
}

#[test]
fn a_writable_pr_with_no_head_branch_is_refused_before_gh_is_asked() {
    let repo = TempRepo::new("lane-writable-no-branch");
    repo.write("a.txt", "a\n");
    // A `gh` that would fail the start otherwise (502) is never asked: the request is refused
    // for what it lacks.
    let gh = fake_gh(&repo);
    fs::write(gh.join("fail"), "").unwrap();
    let (site, _nudges) = site_with(&repo, "pipeline", std::slice::from_ref(&gh));
    let request = serde_json::json!({
        "lane": "easy",
        "kind": "pullRequest",
        "number": 15,
        "title": "Fix CI",
        "writablePr": true,
        "headBranch": "  ",
    });
    let (status, body) = post(&site, LANE_START, &request.to_string());
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body.contains("missing a head branch"), "{body}");
    assert!(!gh.join("calls").exists());
}

#[test]
fn discarding_a_pipeline_while_its_stage_runs_stops_the_agent_and_discards_the_thread() {
    // The agent stops when asked, or ignores it and is ended by force once the wait is over.
    for scenario in ["cancel", "hang"] {
        let repo = TempRepo::new(&format!("lane-discard-live-{scenario}"));
        repo.write("a.txt", "a\n");
        let (site, nudges) = run_site(&repo, scenario);
        let id = start(&site, &issue("easy", 34, false));
        wait_for(
            &site,
            &nudges,
            if scenario == "hang" {
                "running"
            } else {
                "waiting"
            },
        );

        let discard = serde_json::json!({ "pipeline": id }).to_string();
        let (status, body) = post(&site, LANE_DISCARD, &discard);
        assert_eq!(status, StatusCode::OK, "{scenario}: {body}");
        assert_eq!(pipeline(&site, &id)["status"], "stopped", "{scenario}");
        // The run is asked to stop rather than left running in a discarded pipeline; one
        // that ignores it is ended by force, and says so.
        let ended = wait_for(
            &site,
            &nudges,
            if scenario == "hang" {
                "failed"
            } else {
                "ended"
            },
        );
        if scenario == "hang" {
            assert!(ended.to_string().contains("so Postil ended it"), "{ended}");
        }
        // Once nothing runs there, the thread goes too.
        let deadline = Instant::now() + WAIT;
        while super::threads::thread(&site, &id)["state"] != "discarded" {
            assert!(
                Instant::now() < deadline,
                "{scenario}: the thread was never discarded: {}",
                super::threads::thread(&site, &id)
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(pipeline(&site, &id)["status"], "stopped", "{scenario}");
    }
}

const LANE_RESOLVE: &str = "postil://localhost/api/lane/resolve-conflicts";

/// A pull request no thread holds (another's, or one whose thread was ended) gets one run of
/// one stage, whatever lane is chosen: Postil starts the merge in its new worktree, the agent
/// resolves what it stopped on, and the stage's commit concludes it.
#[test]
fn resolving_the_conflicts_of_a_pull_request_with_no_thread_runs_one_stage_only() {
    let repo = TempRepo::new("lane-conflicts-one-stage");
    repo.write("a.txt", "a\n");
    let gh = fake_gh(&repo);
    let (site, nudges) = site_with(&repo, "resolves", std::slice::from_ref(&gh));
    // The pull request's branch and its base both changed `a.txt` since they parted.
    repo.git(&["checkout", "--quiet", "-b", "feature/fix"]);
    repo.write("a.txt", "feature\n");
    repo.commit();
    let head = git_out(&repo.root, &["rev-parse", "HEAD"]);
    repo.git(&["checkout", "--quiet", "trunk"]);
    repo.write("a.txt", "trunk\n");
    repo.commit();
    let trunk = git_out(&repo.root, &["rev-parse", "HEAD"]);
    fs::write(gh.join("head"), &head).unwrap();
    fs::write(gh.join("branch"), "feature/fix").unwrap();

    let request = serde_json::json!({
        "lane": "hard",
        "kind": "pullRequest",
        "number": 12,
        "title": "Make a say b",
        "url": "https://github.com/org/repo/pull/12",
        "baseBranch": "trunk",
        "headBranch": "feature/fix",
        "headOid": head,
        "humanGate": true,
        "extraInstructions": "Also rewrite the parser.",
    });
    // An issue has no conflicts to resolve.
    let mut issue = request.clone();
    issue["kind"] = serde_json::json!("issue");
    let (status, body) = post(&site, LANE_RESOLVE, &issue.to_string());
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = post(&site, LANE_RESOLVE, &request.to_string());
    assert_eq!(status, StatusCode::OK, "{body}");
    let started: serde_json::Value = serde_json::from_str(&body).unwrap();
    let id = started["pipeline"]["id"].as_str().unwrap().to_owned();
    let done = wait_for_pipeline(&site, &nudges, &id, "completed");

    // The Hard lane's implementing stage alone: no plan, no gate, no reviewer, no judge.
    let stages = done["stages"].as_array().unwrap();
    assert_eq!(stages.len(), 1, "{done}");
    assert_eq!(stages[0]["kind"], "implement", "{done}");
    assert_eq!(stages[0]["runId"], id.as_str(), "{done}");
    assert_eq!(get_json(&site, PIPELINES).as_array().unwrap().len(), 1);
    let run = get_json(&site, &format!("{RUN}?id={id}"));
    let said = run.to_string();
    assert!(!said.contains("Also rewrite the parser."), "{said}");

    // The agent was told the merge is started, and where it stopped, and was refused its own.
    let prompt = run["prompt"].as_str().unwrap();
    assert!(
        prompt.contains("Postil has already started the merge"),
        "{prompt}"
    );
    assert!(prompt.contains(&format!("(`{trunk}`)")), "{prompt}");
    assert!(!prompt.contains("git merge --abort"), "{prompt}");
    assert!(
        said.contains("The merge Postil started stopped on these conflicted paths:\\n- `a.txt`"),
        "{said}"
    );
    assert!(said.contains("merge --abort: no"), "{said}");
    assert!(said.contains("reset: no"), "{said}");

    // The stage's commit concluded the merge of the base into the pull request's head.
    let record = super::threads::thread(&site, &id);
    let worktree = PathBuf::from(record["path"].as_str().unwrap());
    let tip = record["tip"].as_str().unwrap();
    let parents = git_out(&worktree, &["rev-list", "--parents", "-n", "1", tip]);
    assert_eq!(parents, format!("{tip} {head} {trunk}"), "{record}");
    assert_eq!(
        fs::read_to_string(worktree.join("a.txt")).unwrap(),
        "feature\ntrunk\n",
        "both sides are kept"
    );
    assert_eq!(git_out(&worktree, &["status", "--porcelain"]), "");

    // The pull request has a thread now: asked again, it is that thread's to answer, and no
    // second pipeline starts.
    let (status, body) = post(&site, LANE_RESOLVE, &request.to_string());
    assert_eq!(status, StatusCode::OK, "{body}");
    let again: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(again["followUp"]["thread"], id.as_str(), "{again}");
    assert_eq!(again["followUp"]["latestRun"], id.as_str(), "{again}");
    assert_eq!(get_json(&site, PIPELINES).as_array().unwrap().len(), 1);
}

/// A conflict that needs the engineer's decision leaves the merge under way: the turn that
/// answers goes on with it, where it is refused a `git merge` of its own, and concludes it.
#[test]
fn a_conflict_that_needs_a_decision_keeps_the_merge_for_the_turn_that_answers() {
    let repo = TempRepo::new("lane-conflicts-decision");
    repo.write("a.txt", "a\n");
    let gh = fake_gh(&repo);
    let (site, nudges) = site_with(&repo, "resolves-asks", std::slice::from_ref(&gh));
    repo.git(&["checkout", "--quiet", "-b", "feature/fix"]);
    repo.write("a.txt", "feature\n");
    repo.commit();
    let head = git_out(&repo.root, &["rev-parse", "HEAD"]);
    repo.git(&["checkout", "--quiet", "trunk"]);
    repo.write("a.txt", "trunk\n");
    repo.commit();
    let trunk = git_out(&repo.root, &["rev-parse", "HEAD"]);
    fs::write(gh.join("head"), &head).unwrap();
    fs::write(gh.join("branch"), "feature/fix").unwrap();

    let request = serde_json::json!({
        "lane": "hard",
        "kind": "pullRequest",
        "number": 12,
        "title": "Make a say b",
        "url": "https://github.com/org/repo/pull/12",
        "baseBranch": "trunk",
        "headBranch": "feature/fix",
        "headOid": head,
    });
    let (status, body) = post(&site, LANE_RESOLVE, &request.to_string());
    assert_eq!(status, StatusCode::OK, "{body}");
    let started: serde_json::Value = serde_json::from_str(&body).unwrap();
    let id = started["pipeline"]["id"].as_str().unwrap().to_owned();
    wait_for_pipeline(&site, &nudges, &id, "needsDecision");

    // Nothing committed, nothing undone: the merge waits as git left it.
    let record = super::threads::thread(&site, &id);
    let worktree = PathBuf::from(record["path"].as_str().unwrap());
    assert_eq!(git_out(&worktree, &["rev-parse", "HEAD"]), head);
    assert_eq!(git_out(&worktree, &["rev-parse", "MERGE_HEAD"]), trunk);
    assert_eq!(
        record["mergeUnderWay"],
        serde_json::json!(["a.txt"]),
        "{record}"
    );

    // The engineer answers in the thread; that turn resolves, and its commit is the merge.
    let answer = serde_json::json!({ "of": id, "text": "Keep both names." }).to_string();
    let (status, body) = post(&site, &format!("{RUN}/follow"), &answer);
    assert_eq!(status, StatusCode::OK, "{body}");
    wait_for_pipeline(&site, &nudges, &id, "completed");
    let record = super::threads::thread(&site, &id);
    let tip = record["tip"].as_str().unwrap();
    let parents = git_out(&worktree, &["rev-list", "--parents", "-n", "1", tip]);
    assert_eq!(parents, format!("{tip} {head} {trunk}"), "{record}");
    assert_eq!(
        fs::read_to_string(worktree.join("a.txt")).unwrap(),
        "feature\ntrunk\n"
    );
    assert_eq!(git_out(&worktree, &["status", "--porcelain"]), "");
    assert!(record.get("mergeUnderWay").is_none(), "{record}");
}

/// A pull request whose branch has its base already has nothing to merge: the one stage
/// fails before its agent starts, saying so, as the thread's own action does.
#[test]
fn resolving_conflicts_with_no_thread_and_nothing_to_merge_says_so() {
    let repo = TempRepo::new("lane-conflicts-none");
    repo.write("a.txt", "a\n");
    let gh = fake_gh(&repo);
    let (site, nudges) = site_with(&repo, "resolves", std::slice::from_ref(&gh));
    let trunk = git_out(&repo.root, &["rev-parse", "HEAD"]);
    repo.git(&["checkout", "--quiet", "-b", "feature/fix"]);
    repo.write("a.txt", "feature\n");
    repo.commit();
    let head = git_out(&repo.root, &["rev-parse", "HEAD"]);
    repo.git(&["checkout", "--quiet", "trunk"]);
    fs::write(gh.join("head"), &head).unwrap();
    fs::write(gh.join("branch"), "feature/fix").unwrap();

    let request = serde_json::json!({
        "lane": "hard",
        "kind": "pullRequest",
        "number": 12,
        "title": "Make a say b",
        "url": "https://github.com/org/repo/pull/12",
        "baseBranch": "trunk",
        "headBranch": "feature/fix",
        "headOid": head,
    });
    let (status, body) = post(&site, LANE_RESOLVE, &request.to_string());
    assert_eq!(status, StatusCode::OK, "{body}");
    let started: serde_json::Value = serde_json::from_str(&body).unwrap();
    let id = started["pipeline"]["id"].as_str().unwrap().to_owned();
    let failed = wait_for_pipeline(&site, &nudges, &id, "failed");
    let said = failed.to_string();
    assert!(
        said.contains(&format!(
            "has trunk ({trunk}) already: there is nothing to merge"
        )),
        "{said}"
    );
    assert!(!said.contains("left no commit"), "{said}");
}

/// The record of thread `id`, from the repository's `threads.json`.
fn thread_record(repo: &TempRepo, id: &str) -> serde_json::Value {
    let threads: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(repo.root.join(".git/postil/threads.json")).unwrap(),
    )
    .unwrap();
    threads["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|thread| thread["id"] == id)
        .unwrap_or_else(|| panic!("no thread {id}: {threads}"))
        .clone()
}

/// An implementer leaves its changes uncommitted, and Postil commits them as its turn ends:
/// the stage completes with them on the thread's branch, the worktree clean, and the
/// reviewer after it reads them.
#[test]
fn an_implementer_s_uncommitted_changes_end_committed_on_the_thread_s_branch() {
    let repo = TempRepo::new("lane-impl-writes");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "pipeline");
    let id = start(&site, &issue("middle", 61, false));
    let done = wait_for_pipeline(&site, &nudges, &id, "completed");
    assert_eq!(done["stages"][0]["kind"], "implement", "{done}");
    assert_eq!(done["stages"][0]["status"], "completed", "{done}");
    assert_eq!(done["stages"][1]["status"], "completed", "{done}");

    let thread = thread_record(&repo, &id);
    assert_ne!(thread["tip"], thread["fork"], "{thread}");
    let branch = thread["branch"].as_str().unwrap();
    assert_eq!(git_out(&repo.root, &["rev-parse", branch]), thread["tip"]);
    assert_eq!(
        git_out(
            &repo.root,
            &[
                "diff",
                "--name-only",
                thread["fork"].as_str().unwrap(),
                branch
            ]
        ),
        "implemented.txt"
    );
    let worktree = Path::new(thread["path"].as_str().unwrap());
    assert_eq!(git_out(worktree, &["status", "--porcelain"]), "");
}

/// An implementer that ends its turn well with nothing changed (it described the change, or
/// asked a question in prose) did not implement: its stage fails and says what it replied,
/// no reviewer reads the nothing it left, and the pipeline does not complete.
#[test]
fn an_implementer_that_changes_no_file_fails_its_stage() {
    let repo = TempRepo::new("lane-impl-nothing");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "pipeline-describes");
    let id = start(&site, &issue("middle", 62, false));
    let failed = wait_for_pipeline(&site, &nudges, &id, "failed");
    assert_eq!(failed["stages"][0]["status"], "failed", "{failed}");
    let error = failed["stages"][0]["error"].as_str().unwrap_or_default();
    assert!(
        error.starts_with(
            "the implementer left no commit: nothing to open a pull request from — Retry \
             runs it again; its reply begins: "
        ),
        "{failed}"
    );
    assert!(failed["stages"][1]["runId"].is_null(), "{failed}");
    let thread = thread_record(&repo, &id);
    assert_eq!(thread["tip"], thread["fork"], "{thread}");
}

/// A file written beside the worktree is in no commit of the thread: an implementer whose
/// only change is there implemented nothing a pull request would hold.
#[test]
fn an_implementer_that_writes_only_outside_its_worktree_fails_its_stage() {
    let repo = TempRepo::new("lane-impl-outside");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "pipeline-writes-outside");
    let id = start(&site, &issue("easy", 63, false));
    let failed = wait_for_pipeline(&site, &nudges, &id, "failed");
    let error = failed["stages"][0]["error"].as_str().unwrap_or_default();
    assert!(
        error.starts_with("the implementer left no commit: "),
        "{failed}"
    );
    // It did write: in the home folder, which the repository's drop removes.
    let worktree = thread_record(&repo, &id)["path"]
        .as_str()
        .unwrap()
        .to_owned();
    let outside = Path::new(&worktree).parent().unwrap().join("outside.txt");
    let home = repo.home().canonicalize().unwrap();
    assert!(outside.starts_with(&home), "{}", outside.display());
    assert!(outside.is_file(), "{}", outside.display());
}

/// An implementer that commits on a branch of its own left the thread's branch, which is
/// the one pushed, where it started: its stage fails and names both branches, rather than
/// complete and offer a pull request that is then refused.
#[test]
fn an_implementer_that_commits_on_a_branch_of_its_own_fails_its_stage() {
    let repo = TempRepo::new("lane-impl-branches");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "pipeline-branches");
    let id = start(&site, &issue("easy", 64, false));
    let failed = wait_for_pipeline(&site, &nudges, &id, "failed");
    let thread = thread_record(&repo, &id);
    let error = failed["stages"][0]["error"].as_str().unwrap_or_default();
    assert!(
        error.starts_with(&format!(
            "the implementer left its worktree on branch agents-own, not on the thread's \
             branch {}",
            thread["branch"].as_str().unwrap()
        )),
        "{failed}"
    );
    assert_ne!(thread["tip"], thread["fork"], "its commit moved the tip");
}

/// Commits that change no file between them (a change, then its revert) leave a pull
/// request nothing to show: the stage fails, though the thread's branch moved.
#[test]
fn an_implementer_whose_commits_change_no_file_fails_its_stage() {
    let repo = TempRepo::new("lane-impl-reverts");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "pipeline-reverts");
    let id = start(&site, &issue("easy", 65, false));
    let failed = wait_for_pipeline(&site, &nudges, &id, "failed");
    let error = failed["stages"][0]["error"].as_str().unwrap_or_default();
    assert!(
        error.starts_with("the implementer left commits that change no file: "),
        "{failed}"
    );
    let thread = thread_record(&repo, &id);
    assert_ne!(thread["tip"], thread["fork"], "{thread}");
}

/// Work Postil could not commit as the turn ended is not "no change": the stage fails with
/// git's reason, and says the work is still in the worktree.
#[test]
fn an_implementer_whose_changes_cannot_be_committed_fails_with_the_reason() {
    let repo = TempRepo::new("lane-impl-uncommitted");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "pipeline-locks-index");
    let id = start(&site, &issue("easy", 66, false));
    let failed = wait_for_pipeline(&site, &nudges, &id, "failed");
    let error = failed["stages"][0]["error"].as_str().unwrap_or_default();
    assert!(
        error.starts_with(
            "the implementer's changes could not be committed and are still in its worktree: \
             no snapshot of the files was taken: "
        ),
        "{failed}"
    );
    assert!(error.contains("index.lock"), "{failed}");
    let worktree = thread_record(&repo, &id)["path"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        fs::read_to_string(Path::new(&worktree).join("a.txt")).unwrap(),
        "implemented\n"
    );
}
