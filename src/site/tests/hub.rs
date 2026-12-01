//! End-to-end tests of the Agentic Developer Hub (`/api/hub*`), capability-tier lane previews
//! (`/api/lanes/preview`), and multi-stage execution pipelines (`/api/pipelines`, `/api/lane/*`).

use super::*;

const HUB: &str = "postil://localhost/api/hub";
const HUB_REPOS: &str = "postil://localhost/api/hub/repos";
const HUB_ISSUES: &str = "postil://localhost/api/hub/issues";
const LANES_PREVIEW: &str = "postil://localhost/api/lanes/preview";
const LANE_START: &str = "postil://localhost/api/lane/start";
const LANE_APPROVE: &str = "postil://localhost/api/lane/gate/approve";
const PIPELINES: &str = "postil://localhost/api/pipelines";

fn wait_for_pipeline_status(
    site: &Site,
    nudges: &mpsc::Receiver<()>,
    pipeline_id: &str,
    target: &str,
) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let list = get_json(site, PIPELINES);
        if let Some(found) = list
            .as_array()
            .and_then(|arr| arr.iter().find(|p| p["id"] == pipeline_id))
        {
            let status = found["status"].as_str().unwrap_or("");
            if status == target {
                return found.clone();
            }
            assert!(
                status != "failed" && status != "stopped",
                "pipeline {pipeline_id} ended unexpectedly in status {status:?}: {found}"
            );
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(
            !left.is_zero(),
            "timed out waiting for pipeline {pipeline_id} to reach {target}"
        );
        let _ = nudges
            .recv_timeout(left.min(Duration::from_millis(200)))
            .ok();
    }
}

#[test]
fn hub_monitored_repos_crud_and_lane_preview() {
    let repo = TempRepo::new("hub-crud");
    repo.write("a.txt", "hello\n");
    let (site, _nudges) = run_site(&repo, "echo");

    let add_body = serde_json::json!({
        "action": "add",
        "path": repo.root,
    })
    .to_string();
    let (status, body) = post(&site, HUB_REPOS, &add_body);
    assert_eq!(status, StatusCode::OK, "{body}");

    let hub = get_json(&site, HUB);
    assert_eq!(hub["repos"].as_array().unwrap().len(), 1);
    assert!(hub["ghAvailable"].is_boolean());

    let settings = get_json(&site, SETTINGS);
    assert!(settings["memory"]["backend"]["kind"].is_string());

    // Preview stage counts for Easy / Middle / Hard lanes.
    let easy = get_json(&site, &format!("{LANES_PREVIEW}?lane=easy&kind=issue"));
    assert_eq!(easy["stages"].as_array().unwrap().len(), 1);

    let middle = get_json(&site, &format!("{LANES_PREVIEW}?lane=middle&kind=issue"));
    assert_eq!(middle["stages"].as_array().unwrap().len(), 3);

    let hard_issue = get_json(&site, &format!("{LANES_PREVIEW}?lane=hard&kind=issue"));
    assert_eq!(hard_issue["stages"].as_array().unwrap().len(), 6);

    let hard_pr = get_json(
        &site,
        &format!("{LANES_PREVIEW}?lane=hard&kind=pullRequest"),
    );
    assert_eq!(hard_pr["stages"].as_array().unwrap().len(), 4);

    // Removing the monitored repo clears it from `/api/hub`.
    let remove_body = serde_json::json!({
        "action": "remove",
        "path": repo.root,
    })
    .to_string();
    let (status, body) = post(&site, HUB_REPOS, &remove_body);
    assert_eq!(status, StatusCode::OK, "{body}");

    let hub_after = get_json(&site, HUB);
    assert_eq!(hub_after["repos"].as_array().unwrap().len(), 0);
}

#[test]
fn hub_create_issue_validates_title_and_monitored_repo() {
    let repo = TempRepo::new("hub-create-issue-validation");
    repo.write("a.txt", "hello\n");
    let (site, _nudges) = run_site(&repo, "echo");

    let empty_title = serde_json::json!({
        "repo": repo.root,
        "title": "   ",
        "body": "desc",
    })
    .to_string();
    let (status, body) = post(&site, HUB_ISSUES, &empty_title);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let unmonitored = serde_json::json!({
        "repo": repo.root,
        "title": "Add auto-sync",
        "body": "desc",
    })
    .to_string();
    let (status, body) = post(&site, HUB_ISSUES, &unmonitored);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[test]
fn easy_lane_issue_runs_single_stage_and_completes() {
    let repo = TempRepo::new("hub-easy-lane");
    repo.write("a.txt", "initial\n");
    let (site, nudges) = run_site(&repo, "writes");

    let start_body = serde_json::json!({
        "lane": "easy",
        "kind": "issue",
        "number": 42,
        "title": "Fix minor typo in README",
        "body": "Please fix typo.",
        "humanGate": false,
    })
    .to_string();
    let (status, body) = post(&site, LANE_START, &start_body);
    assert_eq!(status, StatusCode::OK, "{body}");
    let started: serde_json::Value = serde_json::from_str(&body).unwrap();
    let pipeline_id = started["id"].as_str().unwrap().to_owned();

    let finished = wait_for_pipeline_status(&site, &nudges, &pipeline_id, "completed");
    assert_eq!(finished["lane"], "easy");
    let stages = finished["stages"].as_array().unwrap();
    assert_eq!(stages.len(), 1);
    assert_eq!(stages[0]["kind"], "implement");
    assert_eq!(stages[0]["status"], "completed");
}

#[test]
fn hard_lane_issue_pauses_at_plan_gate_and_completes_after_approval() {
    let repo = TempRepo::new("hub-hard-lane");
    repo.write("a.txt", "initial\n");
    let (site, nudges) = run_site(&repo, "pipeline");

    let start_body = serde_json::json!({
        "lane": "hard",
        "kind": "issue",
        "number": 99,
        "title": "Refactor lock ordering in runner",
        "body": "Ensure no deadlock between worker threads.",
        "humanGate": true,
    })
    .to_string();
    let (status, body) = post(&site, LANE_START, &start_body);
    assert_eq!(status, StatusCode::OK, "{body}");
    let started: serde_json::Value = serde_json::from_str(&body).unwrap();
    let pipeline_id = started["id"].as_str().unwrap().to_owned();

    // Advances automatically through Plan + PlanJudge and pauses at AwaitingGate.
    let gated = wait_for_pipeline_status(&site, &nudges, &pipeline_id, "awaitingGate");
    let gated_stages = gated["stages"].as_array().unwrap();
    assert_eq!(gated_stages.len(), 6);
    assert_eq!(gated_stages[0]["status"], "completed");
    assert_eq!(gated_stages[1]["status"], "completed");
    assert_eq!(gated_stages[2]["status"], "pending");

    // Approve the plan gate to run Implement -> ReviewPropose x2 -> ReviewJudge -> Completed.
    let approve_body = serde_json::json!({
        "pipeline": pipeline_id,
        "acceptedProposals": [],
        "extraInstructions": "Keep diff minimal.",
    })
    .to_string();
    let (status, body) = post(&site, LANE_APPROVE, &approve_body);
    assert_eq!(status, StatusCode::OK, "{body}");

    let finished = wait_for_pipeline_status(&site, &nudges, &pipeline_id, "completed");
    let stages = finished["stages"].as_array().unwrap();
    assert_eq!(stages.len(), 6);
    for (idx, stage) in stages.iter().enumerate() {
        let expected = if idx == 5 { "skipped" } else { "completed" };
        assert_eq!(
            stage["status"], expected,
            "stage {idx} unexpected status: {stage}"
        );
    }
    assert!(
        repo.root.join(".git/postil/pipelines.json").is_file(),
        "pipeline state persisted to disk"
    );
}

#[test]
fn hard_lane_stage_fails_when_plan_output_is_unparseable() {
    let repo = TempRepo::new("hub-hard-lane-parse-fail");
    repo.write("a.txt", "initial\n");
    let (site, nudges) = run_site(&repo, "echo");

    let start_body = serde_json::json!({
        "lane": "hard",
        "kind": "issue",
        "number": 101,
        "title": "Unparseable plan test",
        "body": "Ensure parse failure stops the pipeline instead of advancing.",
        "humanGate": true,
    })
    .to_string();
    let (status, body) = post(&site, LANE_START, &start_body);
    assert_eq!(status, StatusCode::OK, "{body}");
    let started: serde_json::Value = serde_json::from_str(&body).unwrap();
    let pipeline_id = started["id"].as_str().unwrap().to_owned();

    let deadline = Instant::now() + Duration::from_secs(20);
    let failed = loop {
        let list = get_json(&site, PIPELINES);
        if let Some(found) = list
            .as_array()
            .and_then(|arr| arr.iter().find(|p| p["id"] == pipeline_id))
            && found["status"] == "failed"
        {
            break found.clone();
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "timed out waiting for pipeline to fail");
        let _ = nudges
            .recv_timeout(left.min(Duration::from_millis(200)))
            .ok();
    };
    let stages = failed["stages"].as_array().unwrap();
    assert_eq!(stages[0]["status"], "failed");
    assert!(stages[0]["error"].as_str().is_some_and(|e| !e.is_empty()));
    assert_eq!(stages[1]["status"], "pending");
}

#[test]
fn pr_draft_comments_round_trip_and_clear() {
    let repo = TempRepo::new("pr-draft-comments");
    repo.write("a.txt", "hello\n");
    let (site, _nudges) = run_site(&repo, "echo");

    let draft_url = "postil://localhost/api/pr/draft-comments?number=42";
    let initial = get_json(&site, draft_url);
    assert_eq!(initial.as_array().unwrap().len(), 0);

    let save_body = serde_json::json!({
        "number": 42,
        "comments": [
            { "path": "a.txt", "line": 1, "side": "RIGHT", "body": "Nit: capitalize" }
        ]
    })
    .to_string();
    let (status, body) = post(
        &site,
        "postil://localhost/api/pr/draft-comments",
        &save_body,
    );
    assert_eq!(status, StatusCode::OK, "{body}");

    let loaded = get_json(&site, draft_url);
    assert_eq!(loaded.as_array().unwrap().len(), 1);
    assert_eq!(loaded[0]["body"], "Nit: capitalize");

    let (status, _) = call(&site, Method::DELETE, draft_url, "");
    assert_eq!(status, StatusCode::OK);
    let after_clear = get_json(&site, draft_url);
    assert_eq!(after_clear.as_array().unwrap().len(), 0);
}

#[test]
fn search_working_diff_and_file_status_routes_work() {
    let repo = TempRepo::new("search-and-working-diff");
    repo.write("src/demo.rs", "fn needle_target() {}\nfn other() {}\n");
    let (site, _nudges) = run_site(&repo, "echo");

    // Modify tracked file & add untracked file.
    std::fs::write(
        repo.root.join("src/demo.rs"),
        "fn needle_target() { let x = 1; }\nfn other() {}\n",
    )
    .unwrap();
    std::fs::write(repo.root.join("notes.txt"), "untracked\n").unwrap();

    let info = get_json(&site, "postil://localhost/api/repo");
    assert_eq!(info["fileStatus"]["src/demo.rs"], "M");
    assert_eq!(info["fileStatus"]["notes.txt"], "?");

    let search = get_json(&site, "postil://localhost/api/search?q=needle_target");
    let matches = search["matches"].as_array().unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["path"], "src/demo.rs");
    assert_eq!(matches[0]["line"], 1);

    let diff = get_json(&site, "postil://localhost/api/working-diff");
    assert!(
        diff["diff"]
            .as_str()
            .unwrap()
            .contains("+fn needle_target() { let x = 1; }")
    );
}

#[test]
fn inbox_reports_failed_pipeline_and_retry_restarts_failed_stage() {
    let repo = TempRepo::new("pipeline-retry-and-inbox");
    repo.write("a.txt", "initial\n");
    let (site, nudges) = run_site(&repo, "echo");

    let start_body = serde_json::json!({
        "lane": "hard",
        "kind": "issue",
        "number": 202,
        "title": "Retryable failure",
        "body": "Stage 0 fails parse, then inbox reports it and retry re-runs it.",
        "humanGate": true,
    })
    .to_string();
    let (status, body) = post(&site, LANE_START, &start_body);
    assert_eq!(status, StatusCode::OK, "{body}");
    let started: serde_json::Value = serde_json::from_str(&body).unwrap();
    let pipeline_id = started["id"].as_str().unwrap().to_owned();

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let list = get_json(&site, PIPELINES);
        if list
            .as_array()
            .and_then(|arr| arr.iter().find(|p| p["id"] == pipeline_id))
            .is_some_and(|p| p["status"] == "failed")
        {
            break;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "timed out waiting for pipeline to fail");
        let _ = nudges
            .recv_timeout(left.min(Duration::from_millis(200)))
            .ok();
    }

    let inbox = get_json(&site, "postil://localhost/api/inbox");
    let items = inbox.as_array().unwrap();
    assert!(
        items
            .iter()
            .any(|i| i["id"] == pipeline_id && i["kind"] == "pipelineFailed"),
        "expected failed pipeline in inbox: {inbox}"
    );

    let retry_body = serde_json::json!({ "pipeline": pipeline_id }).to_string();
    let (status, body) = post(&site, "postil://localhost/api/lane/retry", &retry_body);
    assert_eq!(status, StatusCode::OK, "{body}");
    let retried: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(
        !retried["historyRunIds"].as_array().unwrap().is_empty(),
        "old failed run id should be archived in historyRunIds"
    );
}

#[test]
fn custom_lane_applies_stage_overrides_and_rejects_mismatched_length() {
    let repo = TempRepo::new("hub-custom-lane");
    repo.write("a.txt", "initial\n");
    let (site, nudges) = run_site(&repo, "writes");

    let settings = get_json(&site, SETTINGS);
    let enabled = settings["settings"]["enabledAgents"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(serde_json::Value::as_str)
        .unwrap()
        .to_owned();

    // Mismatched override count for Easy base lane (expects 1 stage, given 2) returns 400.
    let bad_body = serde_json::json!({
        "lane": "custom",
        "baseLane": "easy",
        "stageOverrides": [
            { "agent": enabled, "model": "custom-m1" },
            { "agent": enabled, "model": "custom-m2" }
        ],
        "kind": "issue",
        "number": 77,
        "title": "Bad override count",
    })
    .to_string();
    let (status, _) = post(&site, LANE_START, &bad_body);
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Valid custom lane overrides stage 0's agent & model and completes.
    let good_body = serde_json::json!({
        "lane": "custom",
        "baseLane": "easy",
        "stageOverrides": [
            { "agent": enabled, "model": "pro" }
        ],
        "kind": "issue",
        "number": 78,
        "title": "Run with custom stage override",
        "body": "Apply custom agent/model override.",
        "humanGate": false,
    })
    .to_string();
    let (status, body) = post(&site, LANE_START, &good_body);
    assert_eq!(status, StatusCode::OK, "{body}");
    let started: serde_json::Value = serde_json::from_str(&body).unwrap();
    let pipeline_id = started["id"].as_str().unwrap().to_owned();

    let finished = wait_for_pipeline_status(&site, &nudges, &pipeline_id, "completed");
    assert_eq!(finished["lane"], "custom");
    let stages = finished["stages"].as_array().unwrap();
    assert_eq!(stages.len(), 1);
    assert_eq!(stages[0]["agent"], enabled);
    assert_eq!(stages[0]["model"], "pro");
    assert_eq!(stages[0]["status"], "completed");
}

#[test]
fn autopilot_routes_pause_toggle_and_settings_validation() {
    let repo = TempRepo::new("autopilot-routes");
    let site = repo.empty_site();

    let view = get_json(&site, "postil://localhost/api/autopilot");
    assert_eq!(view["enabled"], false);
    assert_eq!(view["paused"], false);
    assert_eq!(view["activeCount"], 0);
    assert_eq!(view["entries"], serde_json::json!([]));

    let (status, body) = post(
        &site,
        "postil://localhost/api/autopilot/pause",
        r#"{"paused": true}"#,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let paused: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(paused["paused"], true);

    let (status, body) = post(
        &site,
        "postil://localhost/api/autopilot/pause",
        r#"{"paused": false}"#,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let resumed: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(resumed["paused"], false);

    // Settings validation rejects out-of-range Autopilot bounds.
    for bad in [
        r#"{"autopilot":{"syncIntervalSecs":5}}"#,
        r#"{"autopilot":{"maxConcurrentPipelines":9}}"#,
        r#"{"autopilot":{"quotaPauseThresholdPercent":5}}"#,
    ] {
        let (status, _) = save(&site, bad);
        assert_eq!(status, StatusCode::BAD_REQUEST, "should reject {bad}");
    }

    let (status, body) = save(
        &site,
        r#"{"autopilot":{"enabled":true,"syncIntervalSecs":60,"maxConcurrentPipelines":1,"quotaPauseThresholdPercent":75,"autoReviewPrs":true}}"#,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let after = get_json(&site, "postil://localhost/api/autopilot");
    assert_eq!(after["enabled"], true);
}

#[test]
fn hub_badge_and_events_mark_read_round_trip() {
    let repo = TempRepo::new("hub-events-badge");
    fs::create_dir_all(repo.config()).unwrap();
    let events_json = serde_json::json!({
        "version": 1,
        "events": [
            {
                "id": "ev-1",
                "timestamp": 100,
                "repoPath": repo.root.to_string_lossy(),
                "repoName": "repo",
                "kind": "issue",
                "number": 1,
                "title": "First",
                "url": "https://github.com/org/repo/issues/1",
                "revision": "t1",
                "priority": "P1",
                "eventKind": "issueOpened",
                "summary": "New issue opened",
                "read": false
            },
            {
                "id": "ev-2",
                "timestamp": 101,
                "repoPath": repo.root.to_string_lossy(),
                "repoName": "repo",
                "kind": "pullRequest",
                "number": 2,
                "title": "Second",
                "url": "https://github.com/org/repo/pull/2",
                "revision": "t2:sha",
                "priority": "P0",
                "eventKind": "prCiFailed",
                "summary": "CI checks failing",
                "read": false
            }
        ]
    });
    fs::write(
        repo.config().join("hub-events.json"),
        serde_json::to_vec_pretty(&events_json).unwrap(),
    )
    .unwrap();

    let site = repo.empty_site();
    assert_eq!(
        get_json(&site, "postil://localhost/api/hub/badge")["unreadEvents"],
        2
    );
    assert_eq!(get_json(&site, HUB)["unreadEvents"], 2);

    let (status, body) = post(
        &site,
        "postil://localhost/api/hub/events/read",
        r#"{"id":"ev-1"}"#,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let after_one: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(after_one["unreadEvents"], 1);
    assert_eq!(
        get_json(&site, "postil://localhost/api/hub/badge")["unreadEvents"],
        1
    );

    let (status, body) = post(&site, "postil://localhost/api/hub/events/read", "{}");
    assert_eq!(status, StatusCode::OK, "{body}");
    let after_all: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(after_all["unreadEvents"], 0);
    assert_eq!(
        get_json(&site, "postil://localhost/api/hub/badge")["unreadEvents"],
        0
    );
}

fn sample_auto_issue(repo_path: &str, number: u64, title: &str) -> crate::hub::HubItem {
    crate::hub::evaluate_issue(
        repo_path,
        "bg-b",
        crate::github::GhIssue {
            number,
            title: title.to_owned(),
            body: "Small wording tweak.".to_owned(),
            url: format!("https://github.com/org/bg-b/issues/{number}"),
            labels: vec!["typo".to_owned(), "postil:auto".to_owned()],
            assignees: Vec::new(),
            author: "alice".to_owned(),
            created_at: "2026-12-01T10:00:00Z".to_owned(),
            updated_at: "2026-12-01T10:00:00Z".to_owned(),
            comments_count: 0,
        },
        Vec::new(),
        &[],
    )
}

fn sample_opened_event(id: &str, item: &crate::hub::HubItem) -> crate::hub::HubEvent {
    crate::hub::HubEvent {
        id: id.to_owned(),
        timestamp: 100,
        repo_path: item.repo_path.clone(),
        repo_name: item.repo_name.clone(),
        kind: item.kind,
        number: item.number,
        title: item.title.clone(),
        url: item.url.clone(),
        revision: item.revision.clone(),
        priority: item.priority,
        event_kind: crate::hub::HubEventKind::IssueOpened,
        summary: "New issue opened".to_owned(),
        read: false,
    }
}

#[test]
fn autopilot_runner_pool_launches_background_repo_pipeline_and_enforces_caps() {
    let repo_a = TempRepo::new("autopilot-open-a");
    repo_a.write("a.txt", "open repo\n");
    let repo_b = TempRepo::new("autopilot-bg-b");
    repo_b.write("b.txt", "background repo\n");
    repo_b.commit();

    let (site, _nudges) = run_site(&repo_a, "writes");
    let open_before = get_json(&site, "postil://localhost/api/repo");
    assert_eq!(
        open_before["name"],
        repo_a.root.file_name().unwrap().to_string_lossy().as_ref()
    );

    let current = get_json(&site, SETTINGS);
    let mut updated_settings = current["settings"].clone();
    updated_settings["autopilot"] = serde_json::json!({
        "enabled": true,
        "syncIntervalSecs": 120,
        "notifications": "off",
        "maxConcurrentPipelines": 1,
        "quotaPauseThresholdPercent": 80,
        "autoReviewPrs": false,
        "autoPlanHighPriorityIssues": false,
        "autoFixMyFailingCi": false,
        "autoImplementLabel": "postil:auto",
        "ignoreLabels": ["wip"]
    });
    let (status, reply) = save(&site, &updated_settings.to_string());
    assert_eq!(status, StatusCode::OK, "{reply}");

    let bg_path = repo_b.root.to_string_lossy().into_owned();
    let item1 = sample_auto_issue(&bg_path, 101, "Fix typo in tooltip");
    let item2 = sample_auto_issue(&bg_path, 102, "Fix typo in readme");
    let events = vec![
        sample_opened_event("ev-101", &item1),
        sample_opened_event("ev-102", &item2),
    ];
    let items = vec![item1.clone(), item2.clone()];
    site.process_autopilot_events(&events, &items);

    // Open repo A must NOT have switched.
    let open_after = get_json(&site, "postil://localhost/api/repo");
    assert_eq!(open_after["name"], open_before["name"]);

    // Item 101 launched on pooled background runner for repo B; item 102 deferred by cap (1/1).
    let ap_view = get_json(&site, "postil://localhost/api/autopilot");
    let entries = ap_view["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "entries: {ap_view}");
    assert!(
        entries.iter().any(|e| e["number"] == 101
            && e["outcome"] == "launched"
            && e["pipelineId"].is_string()),
        "expected #101 launched: {ap_view}"
    );
    assert!(
        entries
            .iter()
            .any(|e| e["number"] == 102 && e["outcome"] == "deferredConcurrency"),
        "expected #102 deferred by concurrency cap: {ap_view}"
    );

    assert_eq!(ap_view["pendingCount"], 1);

    // Headless background runner for repo B must NOT eagerly initialize symbol Definitions.
    {
        let bg = site
            .background_projects
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let canon_b = std::fs::canonicalize(&repo_b.root).unwrap();
        let proj_b = bg.get(&canon_b).expect("repo B pooled in background");
        assert!(
            proj_b.definitions.get().is_none(),
            "headless Autopilot runner should not start symbol indexing"
        );
    }

    // Re-feeding item 101's exact revision is deduplicated (no new entry).
    site.process_autopilot_events(&[sample_opened_event("ev-101-dup", &item1)], &[item1]);
    let ap_after_dup = get_json(&site, "postil://localhost/api/autopilot");
    assert_eq!(ap_after_dup["entries"].as_array().unwrap().len(), 2);

    // Wait for the pooled background pipeline on repo B to finish cleanly.
    let runner_b = site.runner_for_repo(&repo_b.root).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if runner_b
            .pipelines()
            .iter()
            .any(|p| p.number == 101 && p.status == crate::run::pipeline::PipelineStatus::Completed)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for pooled background autopilot pipeline: {:?}",
            runner_b.pipelines()
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // Once #101 completes, draining pending Autopilot items automatically launches #102.
    site.drain_pending_autopilot();
    let ap_drained = get_json(&site, "postil://localhost/api/autopilot");
    assert_eq!(ap_drained["pendingCount"], 0);
    assert!(
        ap_drained["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["number"] == 102 && e["outcome"] == "launched"),
        "expected #102 launched after drain: {ap_drained}"
    );
}
