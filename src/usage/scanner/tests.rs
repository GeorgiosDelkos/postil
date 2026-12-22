use super::*;
use crate::testing::TempDir;
use crate::usage::ledger::{CostTotal, Range, aggregate};
use crate::usage::parse_rfc3339_secs;

/// The state a transcript's read was kept at, read as its parser's.
fn resume_of<A: 'static>(stamp: &FileStamp) -> Option<&Resume<A>> {
    stamp
        .resume
        .as_deref()
        .and_then(<dyn std::any::Any + Send + Sync>::downcast_ref::<Resume<A>>)
}

fn test_session() -> Session<'static> {
    Session {
        id: "s",
        postil_dir: Path::new("/none"),
    }
}

/// An over-long user line with a non-object `message` still preserves its timestamp/cwd, an
/// over-long non-JSON line is passed over whole, and a field of another type than the string a
/// line is read for counts as absent.
#[test]
fn a_claude_transcript_skips_an_over_long_line_and_a_field_of_another_type() {
    let dir = TempDir::new("scanner-long-line");
    let path = dir.path().join("s.jsonl");
    let long_user = format!(
        r#"{{"type":"user","timestamp":"2026-11-26T08:00:00Z","message":"{}"}}"#,
        "x".repeat(MAX_LINE_BYTES)
    );
    let long_garbage = format!(r#"["{}"]"#, "y".repeat(MAX_LINE_BYTES));
    let lines = [
        r#"{"type":"user","cwd":5,"timestamp":"2026-11-26T09:00:00Z"}"#,
        &long_user,
        &long_garbage,
        r#"{"type":"assistant","cwd":"/Users/me/repo","requestId":"r1","timestamp":"2026-11-26T10:00:00Z","message":{"model":"m","usage":{"input_tokens":3,"output_tokens":4}}}"#,
        r#"{"type":7,"timestamp":"2026-11-26T11:00:00Z"}"#,
        "[1, 2]",
        r#"{"type":"assistant","requestId":"r2","timestamp":["no"],"message":{"model":"m","usage":{"input_tokens":5,"output_tokens":6}}}"#,
    ];
    fs::write(&path, lines.join("\n")).unwrap();

    let (records, _) = parse_claude_from(&path, &test_session(), 0, None, false);

    assert_eq!(records.len(), 1, "{records:?}");

    let record = &records[0];
    assert_eq!(
        record.repo, "/Users/me/repo",
        "the first cwd that is a string"
    );
    assert_eq!(record.tokens.total_tokens, Some(18));
    // From 08:00 (kept from the over-long user line) to 11:00; over-long garbage is skipped.
    assert_eq!(
        (record.started_at, record.ended_at),
        (1_795_680_000, 1_795_690_800)
    );
}

/// An assistant line too long to hold, a tool call writing a large file, still counts its
/// tokens, its tool calls and its time; the line after it is read.
#[test]
fn an_over_long_assistant_line_counts_its_usage_and_tool_calls() {
    let dir = TempDir::new("scanner-long-assistant");
    let path = dir.path().join("s.jsonl");
    let long = format!(
        r#"{{"type":"assistant","cwd":"/Users/me/repo","requestId":"r1","timestamp":"2026-11-26T08:00:00Z","message":{{"id":"m1","model":"m","content":[{{"type":"text","text":"hi"}},{{"type":"tool_use","input":{{"content":"{}"}}}},{{"type":"tool_use","input":{{}}}}],"usage":{{"input_tokens":3,"output_tokens":4}}}}}}"#,
        "x".repeat(MAX_LINE_BYTES * 2)
    );
    let lines = [
        long.as_str(),
        r#"{"type":"assistant","requestId":"r2","timestamp":"2026-11-26T09:00:00Z","message":{"model":"m","usage":{"input_tokens":5,"output_tokens":6}}}"#,
        "",
    ];
    fs::write(&path, lines.join("\n")).unwrap();

    let (records, _) = parse_claude_from(&path, &test_session(), 0, None, false);
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0].tokens.total_tokens, Some(18));
    assert_eq!(records[0].tool_calls, 2);
    assert_eq!(records[0].repo, "/Users/me/repo");
    assert_eq!(
        records[0].started_at, 1_795_680_000,
        "08:00, the long line's"
    );
}

/// A transcript that grew is read on from where the last scan stopped: a line half written
/// then is read once it is whole, and counted once. One replaced is read again whole.
#[test]
fn a_postil_session_s_transcript_stays_uncounted_as_it_grows() {
    let dir = TempDir::new("scanner-resume-skip");
    let path = dir.path().join("s.jsonl");
    let postil = dir.path().join(".postil");
    let session = Session {
        id: "s",
        postil_dir: &postil,
    };
    let assistant = r#"{"type":"assistant","requestId":"r1","timestamp":"2026-11-26T08:00:00Z","message":{"model":"m","usage":{"input_tokens":3,"output_tokens":1}}}"#;
    let first = format!(
        r#"{{"type":"user","cwd":"{}","timestamp":"2026-11-26T08:00:00Z"}}"#,
        postil.join("worktree").display()
    );
    fs::write(&path, format!("{first}\n{assistant}\n")).unwrap();

    let (prev, mut next) = (HashMap::new(), HashMap::new());
    assert!(cached_claude(&path, &session, false, &prev, &mut next).is_empty());
    assert!(resume_of::<ClaudeAccum>(&next[&path]).is_some_and(|resume| resume.skipped));

    // Lines added hold no cwd of their own: still Postil's session.
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    std::io::Write::write_all(&mut file, format!("{assistant}\n").as_bytes()).unwrap();
    drop(file);
    let prev = std::mem::take(&mut next);
    assert!(cached_claude(&path, &session, false, &prev, &mut next).is_empty());
}

#[test]
fn a_grown_claude_transcript_is_read_on_from_where_it_stopped() {
    let dir = TempDir::new("scanner-resume");
    let path = dir.path().join("s.jsonl");
    let line = |id: &str, hour: u32, input: u32| {
        format!(
            r#"{{"type":"assistant","requestId":"{id}","timestamp":"2026-11-26T{hour:02}:00:00Z","message":{{"model":"m","content":[{{"type":"tool_use"}}],"usage":{{"input_tokens":{input},"output_tokens":1}}}}}}"#
        )
    };

    let first = line("r1", 8, 3);
    let second = line("r2", 9, 5);
    // The second line is being written: no newline yet.
    let (half, rest) = second.split_at(40);
    fs::write(&path, format!("{first}\n{half}")).unwrap();

    let mut prev = HashMap::new();
    let mut next = HashMap::new();
    let scan = |prev: &HashMap<PathBuf, FileStamp>, next: &mut HashMap<PathBuf, FileStamp>| {
        cached_claude(&path, &test_session(), false, prev, next)
    };

    let records = scan(&prev, &mut next);
    assert_eq!(records[0].tokens.total_tokens, Some(4));
    assert_eq!(records[0].tool_calls, 1);

    let resume = resume_of::<ClaudeAccum>(&next[&path]).unwrap();
    assert_eq!(
        resume.offset,
        first.len() as u64 + 1,
        "the end of the whole line"
    );

    // The first line changed in place, at the same length, shows the read went on from
    // where it stopped rather than from the start: the transcript only grows.
    std::mem::swap(&mut prev, &mut next);
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    std::io::Write::write_all(
        &mut file,
        format!("{rest}\n{}\n", line("r3", 10, 7)).as_bytes(),
    )
    .unwrap();
    drop(file);

    let text =
        fs::read_to_string(&path)
            .unwrap()
            .replacen("\"input_tokens\":3", "\"input_tokens\":9", 1);
    fs::write(&path, text).unwrap();

    let records = scan(&prev, &mut next);
    assert_eq!(
        records[0].tokens.total_tokens,
        Some(4 + 6 + 8),
        "{records:?}"
    );
    assert_eq!(records[0].tool_calls, 3, "the half line counted once");
    assert_eq!(records[0].ended_at, 1_795_687_200, "10:00");

    // Not changed since: the records read are given again, not read anew.
    std::mem::swap(&mut prev, &mut next);
    next.clear();
    let again = scan(&prev, &mut next);
    assert!(Arc::ptr_eq(&records, &again));

    // Replaced by another file (another inode), longer than the read went, it is read
    // whole again.
    std::mem::swap(&mut prev, &mut next);
    next.clear();

    let replacement = dir.path().join("new.jsonl");
    let padding = format!(r#"{{"type":"user","note":"{}"}}"#, "x".repeat(400));
    fs::write(&replacement, format!("{}\n{padding}\n", line("r9", 8, 1))).unwrap();
    fs::rename(&replacement, &path).unwrap();

    let records = scan(&prev, &mut next);
    assert_eq!(records[0].tokens.total_tokens, Some(2));
    assert_eq!(records[0].tool_calls, 1);
}

fn seed_claude_and_codex_fixtures(root: &Path) {
    let claude_dir = root.join(".claude/projects/-Users-me-repo");
    fs::create_dir_all(&claude_dir).unwrap();
    fs::write(
        claude_dir.join("sess-cost.jsonl"),
        concat!(
            r#"{"type":"user","cwd":"/Users/me/repo/crates/ui","timestamp":"2026-11-26T10:00:00Z"}"#,
            "\n",
            r#"{"type":"cost-state","startTime":1795687200000,"totalDuration":15000,"modelUsage":{"claude-sonnet-4-6":{"inputTokens":100,"cacheReadInputTokens":400,"cacheCreationInputTokens":50,"outputTokens":80,"thinkingTokens":20,"costUSD":0.05},"claude-haiku-4-5":{"inputTokens":10,"outputTokens":5,"costUSD":0.01}}}"#,
            "\n",
        ),
    )
    .unwrap();
    fs::write(
        claude_dir.join("sess-stream.jsonl"),
        concat!(
            r#"{"type":"assistant","cwd":"/Users/me/repo","requestId":"req_1","timestamp":"2026-11-26T11:00:00Z","message":{"model":"claude-sonnet-4-6","content":[{"type":"thinking"},{"type":"tool_use"}],"usage":{"input_tokens":20,"cache_read_input_tokens":80,"output_tokens":10}}}"#,
            "\n",
            r#"{"type":"assistant","cwd":"/Users/me/repo","requestId":"req_1","timestamp":"2026-11-26T11:00:05Z","message":{"model":"claude-sonnet-4-6","content":[{"type":"text"}],"usage":{"input_tokens":20,"cache_read_input_tokens":80,"output_tokens":30}}}"#,
            "\n",
        ),
    )
    .unwrap();

    // A subagent of `sess-stream`: its requests are in no line of the session's own file.
    let subagents = claude_dir.join("sess-stream/subagents");
    fs::create_dir_all(&subagents).unwrap();
    fs::write(
        subagents.join("agent-a1.jsonl"),
        concat!(
            r#"{"type":"assistant","isSidechain":true,"cwd":"/Users/me/repo","requestId":"req_9","timestamp":"2026-11-26T11:00:03Z","message":{"model":"claude-haiku-4-5","content":[{"type":"tool_use"}],"usage":{"input_tokens":5,"output_tokens":7}}}"#,
            "\n",
        ),
    )
    .unwrap();

    // Beside the transcripts, files that are not `.jsonl` are not read, though they hold
    // what would parse as a request: the counts below would show one.
    let decoy = concat!(
        r#"{"type":"assistant","cwd":"/Users/me/repo","requestId":"req_decoy","timestamp":"2026-11-26T11:00:04Z","message":{"model":"claude-opus-4-1","content":[],"usage":{"input_tokens":100000,"output_tokens":100000}}}"#,
        "\n",
    );
    fs::write(subagents.join("agent-a1.meta.json"), decoy).unwrap();
    fs::write(claude_dir.join("sess-stream.json"), decoy).unwrap();

    // A subagent of `sess-cost`, whose cost-state already counts it: not read again.
    let priced_subagents = claude_dir.join("sess-cost/subagents");
    fs::create_dir_all(&priced_subagents).unwrap();
    fs::write(priced_subagents.join("agent-b1.jsonl"), decoy).unwrap();

    // A cost-state that priced nothing (a cost of 0) still counts its subagents already.
    fs::write(
        claude_dir.join("sess-free.jsonl"),
        r#"{"type":"cost-state","cwd":"/Users/me/repo","startTime":1795687200000,"modelUsage":{"claude-sonnet-4-6":{"inputTokens":1,"outputTokens":1,"costUSD":0}}}"#,
    )
    .unwrap();
    let free_subagents = claude_dir.join("sess-free/subagents");
    fs::create_dir_all(&free_subagents).unwrap();
    fs::write(free_subagents.join("agent-c1.jsonl"), decoy).unwrap();

    let postil_cwd = root.join(".postil/worktrees/R1");
    fs::write(
        claude_dir.join("sess-postil.jsonl"),
        format!(
            r#"{{"type":"cost-state","cwd":"{}","startTime":1795687200000,"modelUsage":{{"sonnet":{{"inputTokens":9999,"outputTokens":9999,"costUSD":9.99}}}}}}"#,
            postil_cwd.display()
        ),
    )
    .unwrap();

    let codex_dir = root.join(".codex/sessions/2026/11/26");
    fs::create_dir_all(&codex_dir).unwrap();
    fs::write(
        codex_dir.join("rollout-1.jsonl"),
        concat!(
            r#"{"timestamp":"2026-11-26T12:00:00Z","type":"session_meta","payload":{"cwd":"/Users/me/repo"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-26T12:00:02Z","type":"turn_context","payload":{"cwd":"/Users/me/repo","model":"gpt-5.3-codex"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-26T12:00:10Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":500,"cached_input_tokens":200,"output_tokens":50,"reasoning_output_tokens":25,"total_tokens":550}}}}"#,
            "\n",
            r#"{"timestamp":"2026-11-26T12:00:20Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":600,"output_tokens":120,"reasoning_output_tokens":40,"total_tokens":1120}}}}"#,
            "\n",
        ),
    )
    .unwrap();
}

#[test]
fn a_refresh_during_a_scan_has_it_go_again_and_a_failed_start_waits_for_nothing() {
    let home = TempDir::new("scanner-again");
    let scanner = SessionScanner::new(Some(home.path().to_owned()));
    lock(&scanner.state).in_flight = true;
    let (_, busy) = scanner.query(QuotaFetch::Cached);
    assert!(busy);
    assert!(
        !lock(&scanner.state).again,
        "a cached read asks for nothing"
    );

    scanner.query(QuotaFetch::Refresh);
    assert!(
        lock(&scanner.state).again,
        "a refresh mid-scan asks for another"
    );

    // The scan sees the request when it ends, scans again, and is over after that.
    scanner.spawn_scan(home.path().to_owned());
    scanner.join_scans();
    let state = lock(&scanner.state);
    assert!(!state.in_flight && !state.again && state.updated.is_some());
}

#[test]
fn scans_claude_codex_grok_and_antigravity_and_skips_postil_worktrees() {
    let home = TempDir::new("cli-scanner-home");
    let root = home.path();
    seed_claude_and_codex_fixtures(root);

    // 3. Grok session with stringified `costUsdTicks` and URL-encoded directory fallback.
    let grok_dir = root.join(".grok/sessions/%2FUsers%2Fme%2Frepo/grok-sess-1");
    fs::create_dir_all(&grok_dir).unwrap();
    fs::write(
        grok_dir.join("signals.json"),
        r#"{"sessionDurationSeconds":22,"toolCallCount":3}"#,
    )
    .unwrap();
    fs::write(
        grok_dir.join("usage.json"),
        r#"{
            "updatedAt": "2026-11-26T13:00:00Z",
            "session": {
                "primaryModelId": "grok-4-fast",
                "modelUsage": {
                    "grok-4-fast": {
                        "inputTokens": 2000,
                        "outputTokens": 150,
                        "cachedReadTokens": 1500,
                        "reasoningTokens": 60,
                        "totalTokens": 2150,
                        "costUsdTicks": "400000000"
                    }
                }
            }
        }"#,
    )
    .unwrap();

    // 4. Antigravity conversation transcript.
    let agy_logs = root.join(".gemini/antigravity-cli/brain/conv-123/.system_generated/logs");
    fs::create_dir_all(&agy_logs).unwrap();
    fs::write(
        agy_logs.join("transcript.jsonl"),
        concat!(
            r#"{"type":"USER_INPUT","content":"Active Workspaces:\n- /Users/me/repo\nCommand Working Directory: /Users/me/repo\n"}"#,
            "\n",
            r#"{"type":"PLANNER_RESPONSE","created_at":"2026-11-26T14:00:00Z","model":"gemini-4-carbon","input_tokens":3000,"cache_read_tokens":2000,"output_tokens":200,"tool_calls":[{"id":"1"},{"id":"2"}]}"#,
            "\n",
            r#"{"type":"PLANNER_RESPONSE","created_at":"2026-11-26T14:00:30Z","model":"gemini-4-carbon","input_tokens":4000,"cache_read_tokens":3500,"output_tokens":300,"tool_calls":[]}"#,
            "\n",
        ),
    )
    .unwrap();

    let scanner = SessionScanner::new(Some(root.to_owned()));
    let (_, busy) = scanner.query(QuotaFetch::Cached);
    assert!(busy);
    scanner.join_scans();
    let (records, busy_after) = scanner.query(QuotaFetch::Cached);
    assert!(!busy_after);

    let now = parse_rfc3339_secs("2026-11-26T15:00:00Z").unwrap();
    let (summary, agents) = aggregate(records.iter(), Some("/Users/me/repo"), Range::Day, now);
    // 3 Claude sessions + 1 Codex + 1 Grok + 1 Antigravity = 6 sessions (not 8: Claude's
    // secondary Haiku bucket and the subagent's transcript do not inflate session count).
    assert_eq!(summary.runs, 6, "{summary:?}");
    assert_eq!(agents["Claude"].totals.runs, 3);
    assert_eq!(agents["Claude"].models.len(), 2);
    // The cost-state sessions, the streamed one, and its subagent's 5 + 7.
    assert_eq!(
        agents["Claude"].totals.total_tokens,
        630 + 15 + 2 + 130 + 12
    );
    assert_eq!(agents["Codex"].totals.total_tokens, 1120);
    assert_eq!(agents["Grok"].totals.total_tokens, 2150);
    assert_eq!(agents["Antigravity"].totals.total_tokens, 7500);
    assert_eq!(agents["Antigravity"].totals.tool_calls, 2);

    let CostTotal::Same(cost) = &summary.cost else {
        panic!("expected USD cost total: {:?}", summary.cost);
    };
    // $0.05 + $0.01 (Claude) + $0.04 (Grok) = $0.10.
    assert!((cost.amount - 0.10).abs() < 1e-9, "{cost:?}");

    assert!(should_skip_cwd(
        "/Volumes/External/.postil/worktrees/repo-1/r1",
        &root.join(".postil")
    ));
    assert!(should_skip_cwd(
        "/private/tmp/postil-quota",
        &root.join(".postil")
    ));
    assert!(!should_skip_cwd("/Users/me/repo", &root.join(".postil")));
}

/// A message cut off at "Command Working Directory:" still gives the session the folder its
/// workspace list names.
#[test]
fn an_antigravity_message_without_a_working_directory_uses_its_workspace_list() {
    let tmp = TempDir::new("scanner-antigravity-workspace");
    let logs = tmp
        .path()
        .join(".gemini/antigravity-cli/brain/conv-1/.system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    fs::write(
        logs.join("transcript.jsonl"),
        concat!(
            r#"{"type":"USER_INPUT","content":"Active Workspaces:\n- /Users/me/repo\nCommand Working Directory:"}"#,
            "\n",
            r#"{"type":"PLANNER_RESPONSE","created_at":"2026-11-26T14:00:00Z","model":"gemini-4-carbon","input_tokens":3000,"output_tokens":200}"#,
            "\n",
        ),
    )
    .unwrap();

    let scanner = SessionScanner::new(Some(tmp.path().to_owned()));
    scanner.query(QuotaFetch::Cached);
    scanner.join_scans();
    let (records, _) = scanner.query(QuotaFetch::Cached);

    let now = parse_rfc3339_secs("2026-11-26T15:00:00Z").unwrap();
    let (summary, _) = aggregate(records.iter(), Some("/Users/me/repo"), Range::Day, now);
    assert_eq!(summary.runs, 1, "{summary:?}");
}

#[test]
fn a_grok_session_is_parsed_again_when_its_signals_or_summary_appear() {
    let home = TempDir::new("cli-scanner-grok-companions");
    let session = home
        .path()
        .join(".grok/sessions/%2FUsers%2Fme%2Frepo/grok-sess-2");
    fs::create_dir_all(&session).unwrap();
    fs::write(
        session.join("usage.json"),
        r#"{"session":{"primaryModelId":"grok-4","totalTokens":10}}"#,
    )
    .unwrap();

    let mut cache = HashMap::new();
    let tool_calls = |cache: &mut HashMap<PathBuf, FileStamp>| -> Vec<(u64, String)> {
        scan_home(home.path(), cache)
            .into_iter()
            .map(|record| (record.tool_calls, record.repo))
            .collect()
    };
    assert_eq!(tool_calls(&mut cache), [(0, "/Users/me/repo".to_owned())]);

    // Written as the session ends, with usage.json unchanged: the record is read again.
    fs::write(session.join("signals.json"), r#"{"toolCallCount":3}"#).unwrap();
    assert_eq!(tool_calls(&mut cache), [(3, "/Users/me/repo".to_owned())]);

    fs::write(
        session.join("summary.json"),
        r#"{"info":{"cwd":"/Users/me/other"}}"#,
    )
    .unwrap();
    assert_eq!(tool_calls(&mut cache), [(3, "/Users/me/other".to_owned())]);
}

#[test]
fn a_codex_transcript_counts_tool_calls_and_its_last_token_count_from_line_heads() {
    let dir = TempDir::new("cli-scanner-codex-heads");
    let file = dir.path().join("rollout-2.jsonl");
    fs::write(
        &file,
        concat!(
            r#"{"timestamp":"2026-11-26T12:00:00Z","type":"session_meta","payload":{"cwd":"/Users/me/repo","model":"gpt-5"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-26T12:00:01Z","type":"response_item","payload":{"type":"function_call","arguments":"{\"cmd\":[\"ls\"]}"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-26T12:00:02Z","type":"response_item","payload":{"output":{"text":"x"},"type":"function_call_output"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-26T12:00:03Z","type":"response_item","payload":{"output":[1,2],"type":"custom_tool_call"}}"#,
            "\n",
            // A payload that is not an object, and a kind that is not a string: their
            // times count, nothing else.
            r#"{"timestamp":"2026-11-26T12:00:04Z","type":"response_item","payload":["function_call"]}"#,
            "\n",
            r#"{"timestamp":"2026-11-26T12:00:05Z","type":7,"payload":{"type":"function_call"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-26T12:00:06Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":9,"output_tokens":1,"total_tokens":10}}}}"#,
            "\n",
        ),
    )
    .unwrap();

    let (records, _) = parse_codex_from(&file, &dir.path().join(".postil"), 0, None, false);
    assert_eq!(records.len(), 1);

    let record = &records[0];
    assert_eq!(record.tool_calls, 2);
    assert_eq!(record.tokens.total_tokens, Some(10));
    assert_eq!(record.model.as_deref(), Some("gpt-5"));
    assert_eq!(record.ended_at - record.started_at, 6);
}

/// A grown Codex transcript is read on from where the last scan stopped, with the cwd, the
/// model and the running token count its earlier lines set: its record is a whole read's.
/// One cut shorter than the read went is read whole again.
#[test]
fn a_grown_codex_transcript_is_read_on_with_what_its_early_lines_set() {
    let dir = TempDir::new("cli-scanner-codex-resume");
    let path = dir.path().join("rollout-3.jsonl");
    let postil = dir.path().join(".postil");
    let tokens = |second: u32, total: u32| {
        format!(
            r#"{{"timestamp":"2026-11-26T12:00:{second:02}Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{total},"output_tokens":0,"total_tokens":{total}}}}}}}}}"#
        )
    };
    let call = |second: u32| {
        format!(
            r#"{{"timestamp":"2026-11-26T12:00:{second:02}Z","type":"response_item","payload":{{"type":"function_call"}}}}"#
        )
    };
    let head = concat!(
        r#"{"timestamp":"2026-11-26T12:00:00Z","type":"session_meta","payload":{"cwd":"/Users/me/repo"}}"#,
        "\n",
        r#"{"timestamp":"2026-11-26T12:00:00Z","type":"turn_context","payload":{"model":"gpt-5.3-codex"}}"#,
        "\n",
    );
    let first = format!("{head}{}\n{}\n", call(1), tokens(2, 100));
    // The next token count is being written: no newline yet.
    let second = tokens(4, 250);
    let (half, rest) = second.split_at(30);
    fs::write(&path, format!("{first}{half}")).unwrap();

    let scan = |prev: &HashMap<PathBuf, FileStamp>, next: &mut HashMap<PathBuf, FileStamp>| {
        cached_resumable(&path, prev, next, |fallback_ts, from, keep| {
            parse_codex_from(&path, &postil, fallback_ts, from, keep)
        })
    };

    let (mut prev, mut next) = (HashMap::new(), HashMap::new());
    let records = scan(&prev, &mut next);
    assert_eq!(records[0].tokens.total_tokens, Some(100));

    let offset = resume_of::<CodexAccum>(&next[&path]).unwrap().offset;
    assert_eq!(offset, first.len() as u64, "the end of the whole lines");

    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    let more = format!("{rest}\n{}\n{}\n", call(5), tokens(6, 400));
    std::io::Write::write_all(&mut file, more.as_bytes()).unwrap();
    drop(file);

    let (whole, _) = parse_codex_from(&path, &postil, 0, None, false);

    // The model changed in place, at the same length, shows the read went on from where it
    // stopped rather than from the start: the transcript only grows.
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.replacen("gpt-5.3", "gpt-5.9", 1)).unwrap();
    std::mem::swap(&mut prev, &mut next);
    let records = scan(&prev, &mut next);
    assert_eq!(format!("{records:?}"), format!("{whole:?}"));

    let record = &records[0];
    assert_eq!(
        record.tokens.total_tokens,
        Some(400),
        "the last running total"
    );
    assert_eq!(record.tool_calls, 2);
    assert_eq!(record.model.as_deref(), Some("gpt-5.3-codex"));
    assert_eq!(record.repo, "/Users/me/repo");
    assert_eq!(record.ended_at - record.started_at, 6);

    // Cut shorter than the read went, in place: read whole again.
    std::mem::swap(&mut prev, &mut next);
    next.clear();
    fs::write(&path, format!("{head}{}\n", tokens(9, 7))).unwrap();
    let records = scan(&prev, &mut next);
    assert_eq!(records[0].tokens.total_tokens, Some(7));
    assert_eq!(records[0].tool_calls, 0);
}

#[test]
fn records_from_a_read_that_failed_are_used_but_not_kept() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new("cli-scanner-read-failed");
    let file = dir.path().join("a.jsonl");
    fs::write(&file, "{}\n").unwrap();

    let prev = HashMap::new();
    let mut next = HashMap::new();
    let records = cached_or_parse(&file, &[], &prev, &mut next, |_| {
        READ_FAILED.set(true);
        Vec::new()
    });
    assert_eq!(records.len(), 0);
    assert!(next.is_empty(), "a failed read was cached");
    assert!(!READ_FAILED.get(), "the flag is left for the next file");

    cached_or_parse(&file, &[], &prev, &mut next, |_| Vec::new());
    assert!(next.contains_key(&file));

    // A file that cannot be opened is a failed read; one gone since it was listed is not.
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    for_each_line(&file, |_| true);
    assert!(READ_FAILED.replace(false));
    for_each_line(&dir.path().join("gone.jsonl"), |_| true);
    assert!(!READ_FAILED.get());

    // So for a session's small JSON files (Grok's `usage.json`, say).
    let json = dir.path().join("usage.json");
    fs::write(&json, "{}").unwrap();
    assert_eq!(read_small_json(&json), Some(serde_json::json!({})));
    assert!(!READ_FAILED.get());

    fs::set_permissions(&json, fs::Permissions::from_mode(0o000)).unwrap();
    assert_eq!(read_small_json(&json), None);
    assert!(READ_FAILED.replace(false));
    assert_eq!(read_small_json(&dir.path().join("gone.json")), None);
    assert!(!READ_FAILED.get());
}

#[test]
fn disarmed_scan_ended_guard_never_clears_a_newer_scan_while_armed_recovers_unwind() {
    let shared = Mutex::new(ScanState::default());
    {
        let mut guard = ScanEnded::new(&shared);
        {
            let mut state = lock(&shared);
            state.in_flight = true;
            state.again = true;
        }
        // Normal exit path clears `in_flight` and disarms before releasing the mutex; a
        // newer scan that immediately sets `in_flight = true` must stay untouched when
        // `guard` drops.
        guard.disarm();
    }

    {
        let state = lock(&shared);
        assert!(state.in_flight, "disarmed guard cleared newer scan");
        assert!(state.again, "disarmed guard cleared newer again flag");
    }

    // An armed guard (as on unwind) clears `in_flight` and `again` without poisoning `updated`.
    {
        let _armed = ScanEnded::new(&shared);
    }

    let state = lock(&shared);
    assert!(!state.in_flight);
    assert!(!state.again);
    assert!(state.updated.is_none());
}

#[test]
fn claude_line_preserves_usage_with_malformed_content_and_skips_user_message() {
    let postil_dir = Path::new("/tmp/postil-test-dir");
    let mut acc = ClaudeAccum::default();
    let mut skipped = false;

    // A user line with a deeply nested non-assistant payload must not affect usage.
    let user_line = br#"{"type":"user","cwd":"/tmp/work","timestamp":"2026-01-01T00:00:00Z","message":{"role":"user","content":[{"type":"tool_result","content":"huge text"}]}}"#;
    assert!(read_claude_line(
        user_line,
        &mut acc,
        &mut skipped,
        postil_dir
    ));
    assert!(!skipped);
    assert_eq!(acc.tool_calls, 0);

    // Assistant message whose `content` is an object instead of an array still keeps usage.
    let obj_content = br#"{"type":"assistant","requestId":"req-1","message":{"model":"claude-sonnet-4-6","content":{"unexpected":true},"usage":{"input_tokens":100,"output_tokens":25}}}"#;
    assert!(read_claude_line(
        obj_content,
        &mut acc,
        &mut skipped,
        postil_dir
    ));
    assert_eq!(acc.requests.len(), 1);
    assert_eq!(acc.tool_calls, 0);

    // Assistant message whose `content` array mixes strings, nulls, and valid tool_use blocks
    // keeps usage and counts only the valid tool_use blocks.
    let mixed_content = br#"{"type":"assistant","requestId":"req-2","message":{"model":"claude-sonnet-4-6","content":["str",null,42,{"type":123},{"type":"tool_use","input":{"a":1}},{"type":"text","text":"ok"}],"usage":{"input_tokens":200,"output_tokens":50}}}"#;
    assert!(read_claude_line(
        mixed_content,
        &mut acc,
        &mut skipped,
        postil_dir
    ));
    assert_eq!(acc.requests.len(), 2);
    assert_eq!(acc.tool_calls, 1);
}

#[test]
fn session_scanner_with_cache_round_trips_across_restart() {
    let home = TempDir::new("scanner-cache-rt");
    seed_claude_and_codex_fixtures(home.path());
    let cache = home.path().join("usage-cache.json");

    let first = SessionScanner::with_cache(Some(home.path().to_owned()), Some(cache.clone()));
    let _ = first.query(QuotaFetch::Refresh);
    first.join_scans();
    let (runs1, _) = first.query(QuotaFetch::Cached);
    assert!(!runs1.is_empty());
    assert!(cache.exists(), "scan should persist usage-cache.json");

    // Second scanner starts with warm cache before any scan runs.
    let second = SessionScanner::with_cache(Some(home.path().to_owned()), Some(cache));
    let (cached_runs, _) = second.query(QuotaFetch::Cached);
    second.join_scans();
    assert_eq!(cached_runs.len(), runs1.len());
}
