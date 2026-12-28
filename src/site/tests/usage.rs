//! Tests of `/api/usage`, `/api/usage/refresh`, and durable per-model usage tracking.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::usage::quota::{QuotaPoller, QuotaReport, QuotaStatus, QuotaWindow};

fn make_executable(dir: &Path, name: &str) {
    let path = dir.join(name);
    fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn usage_lists_installed_built_in_agents_with_live_quotas_and_refresh() {
    let repo = TempRepo::new("usage-built-in");
    let bin = repo.root.join(".git/fake-bin");
    fs::create_dir_all(&bin).unwrap();
    make_executable(&bin, "claude");
    make_executable(&bin, "codex");

    let calls = Arc::new(AtomicUsize::new(0));
    let probe_calls = Arc::clone(&calls);
    let poller = QuotaPoller::new(move |name, _| {
        let count = probe_calls.fetch_add(1, Ordering::SeqCst) + 1;
        QuotaReport {
            status: QuotaStatus::Ok,
            plan: Some(if name == "Claude" { "Max" } else { "Plus" }.to_owned()),
            windows: vec![QuotaWindow {
                label: "5-hour window".to_owned(),
                short_label: Some("5h".to_owned()),
                model: None,
                used_percent: if name == "Claude" { 42.0 } else { 15.0 },
                resets_at: Some(1_800_000_000),
                detail: Some(format!("call {count}")),
            }],
            credits: None,
            message: None,
            fetched_at: Some(1_795_000_000),
            retry_after: None,
            unverified_unavailable: false,
            is_saved: false,
            needs_action: false,
            retry_at: None,
        }
    });

    let search = OsString::from(&bin);
    let scanner = Scanner::new(move || search.clone());
    // Wait so the first GET sees the finished scan immediately.
    let _ = scanner.wait();

    let site =
        Site::new(Some(&repo.config()), None, None, scanner, quiet()).with_quota_poller(poller);
    site.open(Repo::open(&repo.root).unwrap(), LiveRun::Stop)
        .unwrap();

    let usage = "postil://localhost/api/usage?scope=project&range=7d";
    let first = get_json(&site, usage);
    assert_eq!(
        first["polling"], true,
        "the first GET starts the probes: {first}"
    );
    site.quotas.join_probes();
    let body = get_json(&site, usage);
    assert_eq!(body["polling"], false, "{body}");

    let agents = body["agents"].as_array().unwrap();
    let names: Vec<&str> = agents
        .iter()
        .map(|agent| agent["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Claude", "Codex"]);
    assert_eq!(agents[0]["quota"]["status"], "ok");
    assert_eq!(agents[0]["quota"]["plan"], "Max");
    assert_eq!(agents[0]["quota"]["windows"][0]["usedPercent"], 42.0);
    assert_eq!(agents[1]["quota"]["plan"], "Plus");

    let before_refresh = calls.load(Ordering::SeqCst);
    assert_eq!(before_refresh, 2);

    // POST /api/usage/refresh forces fresh probes.
    let (status, _) = post(
        &site,
        "postil://localhost/api/usage/refresh?scope=project&range=7d",
        "",
    );
    assert_eq!(status, StatusCode::OK);
    site.quotas.join_probes();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        4,
        "refresh re-runs both probes"
    );

    // The two refresh probes run at once, so either may be call 3.
    let refreshed = get_json(&site, usage);
    let mut details: Vec<&str> = refreshed["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|agent| agent["quota"]["windows"][0]["detail"].as_str().unwrap())
        .collect();
    details.sort_unstable();
    assert_eq!(
        details,
        ["call 3", "call 4"],
        "the page shows the new results"
    );
}

#[test]
fn a_built_in_agent_with_history_but_no_program_is_not_probed_and_says_not_installed() {
    let repo = TempRepo::new("usage-uninstalled");
    let bin = repo.root.join(".git/empty-bin");
    fs::create_dir_all(&bin).unwrap();

    let config = repo.config();
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("usage.jsonl"),
        concat!(
            r#"{"version":1,"runId":"R1","repo":"/elsewhere","agent":"Claude","#,
            r#""origin":"notes","outcome":"ended","startedAt":1,"endedAt":2}"#,
            "\n",
        ),
    )
    .unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let probe_calls = Arc::clone(&calls);
    let poller = QuotaPoller::new(move |_, _| {
        probe_calls.fetch_add(1, Ordering::SeqCst);
        QuotaReport::unavailable("probed")
    });

    let search = OsString::from(&bin);
    let scanner = Scanner::new(move || search.clone());
    let _ = scanner.wait();
    let site = Site::new(Some(&config), None, None, scanner, quiet()).with_quota_poller(poller);

    let body = get_json(&site, "postil://localhost/api/usage?scope=all&range=all");
    let claude = &body["agents"][0];
    assert_eq!(claude["name"], "Claude", "{body}");
    assert_eq!(claude["builtIn"], true);
    assert_eq!(claude["quota"]["message"], "Not installed on PATH");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "an absent program is never probed"
    );
}

#[test]
fn a_finished_run_records_model_tokens_and_cost_that_survive_note_deletion() {
    let repo = TempRepo::new("usage-run");
    repo.write("src/a.rs", "one\ntwo\nthree\n");
    let (site, nudges) = run_site(&repo, "turn");
    let site = site.with_quota_poller(QuotaPoller::new(|_, _| {
        QuotaReport::unavailable("test stub")
    }));

    post_note(&site, "src/a.rs", 1, 1, "check this");

    let (status, body) = send(&site, &["N1"]);
    assert_eq!(status, StatusCode::OK, "{body}");

    let run = wait_for(&site, &nudges, "ended");
    assert_eq!(run["id"], "R1");

    // Delete the note, which removes R1.jsonl from the repo, and verify usage survives.
    let (status, body) = delete(&site, &format!("{NOTES}?id=N1"));
    assert_eq!(status, StatusCode::OK, "{body}");

    site.agents.wait();
    let usage = wait_for_usage_runs(&site, 1);

    assert_eq!(usage["summary"]["runs"], 1);
    assert_eq!(usage["summary"]["totalTokens"], 160);
    assert_eq!(usage["summary"]["inputTokens"], 120);
    assert_eq!(usage["summary"]["outputTokens"], 30);
    assert_eq!(usage["summary"]["cachedReadTokens"], 40);
    assert_eq!(usage["summary"]["thoughtTokens"], 10);
    assert_eq!(usage["summary"]["cost"]["currency"], "USD");

    let cost = usage["summary"]["cost"]["amount"].as_f64().unwrap();
    assert!((cost - 0.02).abs() < 1e-9, "cost={cost}");

    let fake = usage["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["name"] == "Fake")
        .expect("custom agent Fake is listed");
    assert_eq!(fake["builtIn"], false);
    assert_eq!(fake["enabled"], true);
    assert_eq!(
        fake["quota"]["message"],
        "Custom agent — no provider quota source"
    );
    assert_eq!(fake["activity"]["runs"], 1);
    assert_eq!(fake["activity"]["models"][0]["model"], "m");
    assert_eq!(fake["activity"]["models"][0]["totalTokens"], 160);
}

fn wait_for_usage_runs(site: &Site, expected: u64) -> serde_json::Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let usage = get_json(site, "postil://localhost/api/usage?scope=project&range=24h");
        if usage["summary"]["runs"].as_u64() == Some(expected) || Instant::now() >= deadline {
            return usage;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_kept_agent_follow_up_records_only_its_session_cost_delta() {
    let repo = TempRepo::new("usage-followup-delta");
    repo.write("src/a.rs", "one\ntwo\nthree\n");
    let (site, nudges) = run_site(&repo, "turn");
    let site = site.with_quota_poller(QuotaPoller::new(|_, _| {
        QuotaReport::unavailable("test stub")
    }));

    post_note(&site, "src/a.rs", 1, 1, "check this");
    assert_eq!(send(&site, &["N1"]).0, StatusCode::OK);

    let first = wait_for_run(&site, &nudges, "R1");
    assert_eq!(first["status"], "ended");

    // Follow up on the same kept agent: fake-agent reports cumulative cost 0.04 on prompt 2,
    // so R2 should log only its 0.02 delta (total 0.04 across both runs, not 0.06).
    let (status, body) = post(
        &site,
        &format!("{RUN}/follow"),
        &serde_json::json!({ "of": "R1", "text": "one more tweak" }).to_string(),
    );
    assert_eq!(status, StatusCode::OK, "{body}");

    let second = wait_for_run(&site, &nudges, "R2");
    assert_eq!(second["status"], "ended");

    site.agents.wait();
    let usage = wait_for_usage_runs(&site, 2);

    assert_eq!(usage["summary"]["runs"], 2);

    let cost = usage["summary"]["cost"]["amount"].as_f64().unwrap();
    assert!(
        (cost - 0.04).abs() < 1e-9,
        "expected 0.04 cumulative, got {cost}"
    );
}

#[test]
fn grok_meta_usage_records_tokens_and_per_turn_cost_across_follow_ups() {
    let repo = TempRepo::new("usage-grok-meta");
    repo.write("src/a.rs", "one\ntwo\nthree\n");
    let (site, nudges) = run_site(&repo, "grok-usage");
    let site = site.with_quota_poller(QuotaPoller::new(|_, _| {
        QuotaReport::unavailable("test stub")
    }));

    post_note(&site, "src/a.rs", 1, 1, "check this");
    assert_eq!(send(&site, &["N1"]).0, StatusCode::OK);
    assert_eq!(wait_for_run(&site, &nudges, "R1")["status"], "ended");

    // Turn 2 reports a smaller per-turn cost ($0.01 vs $0.02), which sums to $0.03.
    let (status, body) = post(
        &site,
        &format!("{RUN}/follow"),
        &serde_json::json!({ "of": "R1", "text": "follow up" }).to_string(),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(wait_for_run(&site, &nudges, "R2")["status"], "ended");

    site.agents.wait();
    let usage = wait_for_usage_runs(&site, 2);
    assert_eq!(usage["summary"]["runs"], 2);
    assert_eq!(usage["summary"]["inputTokens"], 3000);
    assert_eq!(usage["summary"]["outputTokens"], 100);
    assert_eq!(usage["summary"]["cachedReadTokens"], 400);
    assert_eq!(usage["summary"]["cachedWriteTokens"], 20);
    assert_eq!(usage["summary"]["thoughtTokens"], 50);
    assert_eq!(usage["summary"]["totalTokens"], 3100);

    let cost = usage["summary"]["cost"]["amount"].as_f64().unwrap();
    assert!(
        (cost - 0.03).abs() < 1e-9,
        "expected 0.03 across both turns, got {cost}"
    );
}

#[test]
fn an_unreadable_ledger_is_an_error_naming_the_file() {
    let repo = TempRepo::new("usage-unreadable");
    // A directory where the ledger should be: it exists, and reading it fails.
    fs::create_dir_all(repo.config().join("usage.jsonl")).unwrap();

    let site = repo.empty_site();
    let (status, body) = get(&site, "postil://localhost/api/usage");
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.contains("cannot read the usage ledger"), "{body}");
    assert!(body.contains("usage.jsonl"), "{body}");
}

#[test]
fn invalid_usage_query_params_are_refused() {
    let repo = TempRepo::new("usage-params");
    let site = repo.empty_site();
    assert_eq!(
        get(&site, "postil://localhost/api/usage?scope=bogus").0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        get(&site, "postil://localhost/api/usage?range=1y").0,
        StatusCode::BAD_REQUEST
    );
}

#[test]
fn usage_without_a_project_covers_every_project_whatever_scope_is_asked() {
    let repo = TempRepo::new("usage-scope");
    let site = repo.empty_site();
    for query in ["", "?scope=project", "?scope=all"] {
        let body = get_json(&site, &format!("postil://localhost/api/usage{query}"));
        assert_eq!(body["scope"], "all", "{query}: {body}");
        assert_eq!(body["hasProject"], false);
    }

    site.open(Repo::open(&repo.root).unwrap(), LiveRun::Stop)
        .unwrap();
    let body = get_json(&site, "postil://localhost/api/usage");
    assert_eq!(
        body["scope"], "project",
        "a project defaults to itself: {body}"
    );

    let body = get_json(&site, "postil://localhost/api/usage?scope=all");
    assert_eq!(body["scope"], "all", "{body}");
}

#[test]
fn usage_lists_an_agent_only_when_it_is_installed_or_has_history() {
    let repo = TempRepo::new("usage-listed");
    let bin = repo.root.join(".git/fake-bin");
    fs::create_dir_all(&bin).unwrap();
    make_executable(&bin, "installed-tool");

    let config = repo.config();
    fs::create_dir_all(&config).unwrap();

    let record = |agent: &str| {
        serde_json::json!({
            "version": 1, "runId": "R1", "repo": "/elsewhere", "agent": agent,
            "origin": "notes", "outcome": "ended", "startedAt": 1, "endedAt": 2,
        })
        .to_string()
    };
    fs::write(
        config.join("usage.jsonl"),
        format!("{}\n{}\n", record("Used"), record("Removed")),
    )
    .unwrap();

    let search = OsString::from(&bin);
    let scanner = Scanner::new(move || search.clone());
    let _ = scanner.wait();
    let site = Site::new(Some(&config), None, None, scanner, quiet())
        .with_quota_poller(QuotaPoller::new(|_, _| QuotaReport::unavailable("probed")));
    let settings = serde_json::json!({
        "customAgents": [
            { "name": "Installed", "command": "installed-tool --acp" },
            { "name": "Used", "command": "missing-tool" },
            { "name": "Idle", "command": "missing-tool" },
        ],
        "enabledAgents": ["Installed"],
        "agent": { "name": "Installed" },
    });
    assert_eq!(save(&site, &settings.to_string()).0, StatusCode::OK);

    let body = get_json(&site, "postil://localhost/api/usage?scope=all&range=all");
    let listed: Vec<(&str, bool)> = body["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|agent| (agent["name"].as_str().unwrap(), agent["enabled"] == true))
        .collect();
    // Idle is neither installed nor used; Removed is no longer in the settings but has runs.
    assert_eq!(
        listed,
        [("Installed", true), ("Used", false), ("Removed", false)],
        "{body}"
    );

    // The runs started in 1970: the last 24 hours, counted back from the clock, have none.
    let body = get_json(&site, "postil://localhost/api/usage?scope=all&range=24h");
    assert_eq!(body["summary"]["runs"], 0, "{body}");
}

#[test]
fn usage_combines_postil_ledger_with_local_cli_transcripts_without_double_counting() {
    use crate::usage::scanner::SessionScanner;

    let repo = TempRepo::new("usage-cli-scan");
    let fake_home = crate::testing::TempDir::new("usage-fake-home");
    let now = crate::usage::now_secs();

    // 1. A Postil ledger record on this repo.
    let config = repo.config();
    fs::create_dir_all(&config).unwrap();

    let repo_root = repo.root.to_string_lossy().into_owned();
    let ledger_line = serde_json::json!({
        "version": 1,
        "runId": "R1",
        "repo": repo_root,
        "agent": "Antigravity",
        "model": "gemini-4-carbon",
        "origin": "notes",
        "outcome": "ended",
        "startedAt": now - 60,
        "endedAt": now - 40,
        "inputTokens": 1000,
        "outputTokens": 200,
        "totalTokens": 1200,
    });
    fs::write(config.join("usage.jsonl"), format!("{ledger_line}\n")).unwrap();

    // 2. An external Antigravity CLI transcript on a subdirectory of the same repo, plus one
    //    inside `~/.postil` that must be ignored because Postil already recorded it.
    let agy_ext = fake_home
        .path()
        .join(".gemini/antigravity-cli/brain/ext-1/.system_generated/logs");
    fs::create_dir_all(&agy_ext).unwrap();
    fs::write(
        agy_ext.join("transcript.jsonl"),
        format!(
            concat!(
                r#"{{"type":"USER_INPUT","content":"Command Working Directory: {}/src\n"}}"#,
                "\n",
                r#"{{"type":"PLANNER_RESPONSE","model":"gemini-4-carbon","input_tokens":500,"output_tokens":100,"tool_calls":[{{"id":"t1"}}]}}"#,
                "\n",
            ),
            repo.root.display()
        ),
    )
    .unwrap();

    let agy_dup = fake_home
        .path()
        .join(".gemini/antigravity-cli/brain/dup-1/.system_generated/logs");
    fs::create_dir_all(&agy_dup).unwrap();
    fs::write(
        agy_dup.join("transcript.jsonl"),
        format!(
            concat!(
                r#"{{"type":"USER_INPUT","content":"Command Working Directory: {}\n"}}"#,
                "\n",
                r#"{{"type":"PLANNER_RESPONSE","model":"gemini-4-carbon","input_tokens":9000,"output_tokens":900}}"#,
                "\n",
            ),
            fake_home.path().join(".postil/worktrees/R1").display()
        ),
    )
    .unwrap();

    let bin = repo.root.join(".git/fake-bin");
    fs::create_dir_all(&bin).unwrap();
    make_executable(&bin, "agy");

    let search = OsString::from(&bin);
    let scanner = Scanner::new(move || search.clone());
    let _ = scanner.wait();

    let site = Site::new(Some(&config), None, None, scanner, quiet())
        .with_quota_poller(QuotaPoller::new(|_, _| QuotaReport::unavailable("stub")))
        .with_session_scanner(SessionScanner::new(Some(fake_home.path().to_owned())));
    site.open(Repo::open(&repo.root).unwrap(), LiveRun::Stop)
        .unwrap();

    let first = get_json(
        &site,
        "postil://localhost/api/usage?scope=project&range=24h",
    );
    assert_eq!(first["polling"], true, "first call starts session scan");
    site.sessions.join_scans();
    site.quotas.join_probes();

    let merged = get_json(
        &site,
        "postil://localhost/api/usage?scope=project&range=24h",
    );
    assert_eq!(merged["polling"], false);
    assert_eq!(merged["summary"]["runs"], 2);
    assert_eq!(merged["summary"]["totalTokens"], 1800);

    let agy = merged["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "Antigravity")
        .unwrap();
    assert_eq!(agy["activity"]["runs"], 2);
    assert_eq!(agy["activity"]["totalTokens"], 1800);
}

#[test]
fn the_ledger_cache_reads_appends_waits_out_a_torn_line_and_rereads_a_replaced_file() {
    use std::io::Write as _;

    let repo = TempRepo::new("usage-ledger-cache");
    let config = repo.config();
    fs::create_dir_all(&config).unwrap();

    let file = config.join("usage.jsonl");
    let line = |id: &str| {
        serde_json::json!({
            "version": 1, "runId": id, "repo": "/r", "agent": "Claude", "origin": "notes",
            "outcome": "ended", "startedAt": 1, "endedAt": 2,
        })
        .to_string()
    };

    let ids = |records: &[crate::usage::ledger::LedgerRecord]| -> Vec<String> {
        records.iter().map(|record| record.run_id.clone()).collect()
    };

    let site = Site::new(
        Some(&config),
        None,
        None,
        Scanner::new(OsString::new),
        quiet(),
    );

    assert_eq!(
        ids(&site.read_ledger_cached(&file).unwrap()),
        Vec::<String>::new()
    );
    fs::write(&file, format!("{}\n", line("R1"))).unwrap();

    let first = site.read_ledger_cached(&file).unwrap();
    assert_eq!(ids(&first), ["R1"]);
    assert!(
        Arc::ptr_eq(&first, &site.read_ledger_cached(&file).unwrap()),
        "unchanged: the cached records, not a copy"
    );

    // Unchanged in length and time, the file is not even opened: one that cannot be read now
    // (`chmod` changes neither) still answers from the cache.
    let mode = |mode| {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&file, fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o000);
    let unopened = site.read_ledger_cached(&file);
    mode(0o644);
    assert!(Arc::ptr_eq(&first, &unopened.unwrap()));

    // A torn last line (a run still writing it): not parsed, and polls while it stays torn
    // reuse the records rather than copying them each time.
    let torn = line("R2");
    let (head, tail) = torn.split_at(10);
    let mut append = fs::OpenOptions::new().append(true).open(&file).unwrap();
    append.write_all(head.as_bytes()).unwrap();

    let during = site.read_ledger_cached(&file).unwrap();
    assert_eq!(ids(&during), ["R1"]);
    assert!(Arc::ptr_eq(
        &during,
        &site.read_ledger_cached(&file).unwrap()
    ));
    append.write_all(format!("{tail}\n").as_bytes()).unwrap();
    assert_eq!(ids(&site.read_ledger_cached(&file).unwrap()), ["R1", "R2"]);

    // Replaced by a shorter file (another inode): read again from the start.
    let replacement = config.join("usage.jsonl.new");
    fs::write(&replacement, format!("{}\n", line("R3"))).unwrap();
    fs::rename(&replacement, &file).unwrap();
    assert_eq!(ids(&site.read_ledger_cached(&file).unwrap()), ["R3"]);
    fs::remove_file(&file).unwrap();
    assert_eq!(
        ids(&site.read_ledger_cached(&file).unwrap()),
        Vec::<String>::new()
    );
}
