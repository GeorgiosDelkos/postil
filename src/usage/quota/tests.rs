use super::*;

#[test]
fn parses_codex_app_server_rate_limits() {
    let account = serde_json::json!({
        "id": 2,
        "result": { "authMode": "chatgpt", "planType": "plus" }
    });
    let limits = serde_json::json!({
        "id": 3,
        "result": {
            "rateLimits": {
                "primary": {
                    "usedPercent": 21.0, "windowDurationMins": 300, "resetsAt": 1_795_620_000
                },
                "secondary": {
                    "usedPercent": 48.0, "windowDurationMins": 10080, "resetsAt": 1_796_000_000
                },
                "credits": { "hasCredits": true, "unlimited": false, "balance": "12.50" }
            }
        }
    });

    let report = parse_codex_quota(Some(&account), Some(&limits));
    assert_eq!(report.status, QuotaStatus::Ok);
    assert_eq!(report.plan.as_deref(), Some("Plus"));
    assert_eq!(report.windows.len(), 2);
    assert_eq!(report.windows[0].label, "5-hour window");
    assert_eq!(report.windows[1].label, "7-day window");
    assert!((report.credits.unwrap().remaining.unwrap() - 12.5).abs() < 1e-6);
}

/// A null `authMode` or `planType` counts as absent, so the same field inside `account` is read.
#[test]
fn a_null_codex_account_field_falls_back_to_the_one_inside_the_account() {
    let limits = serde_json::json!({ "id": 3, "result": { "rateLimits": {} } });

    let api_key = serde_json::json!({
        "id": 2,
        "result": { "authMode": null, "account": { "type": "apiKey" } }
    });
    let report = parse_codex_quota(Some(&api_key), Some(&limits));
    assert_eq!(report.status, QuotaStatus::Unavailable);
    assert!(
        report
            .message
            .as_deref()
            .unwrap()
            .starts_with("API key mode"),
        "{report:?}"
    );

    let plus = serde_json::json!({
        "id": 2,
        "result": { "planType": null, "account": { "type": "chatgpt", "planType": "plus" } }
    });
    let limits = serde_json::json!({
        "id": 3,
        "result": { "rateLimits": { "primary": { "usedPercent": 21.0, "windowDurationMins": 300 } } }
    });
    let report = parse_codex_quota(Some(&plus), Some(&limits));
    assert_eq!(report.plan.as_deref(), Some("Plus"));
}

/// A probe whose first call waits until `release` is sent to it, and that reports which
/// call each result came from.
fn gated_poller() -> (QuotaPoller, mpsc::Receiver<()>, mpsc::Sender<()>) {
    let (release, gate) = mpsc::channel::<()>();
    let (entered, started) = mpsc::channel::<()>();
    let gate = Mutex::new(Some((gate, entered)));
    let calls = Mutex::new(0_u32);

    let poller = QuotaPoller::new(move |_, _| {
        let call = {
            let mut calls = lock(&calls);
            *calls += 1;
            *calls
        };

        let first = lock(&gate).take();
        if let Some((gate, entered)) = first {
            entered.send(()).unwrap();
            gate.recv().unwrap();
        }

        QuotaReport::unavailable(format!("call {call}"))
    });

    (poller, started, release)
}

/// Claude's report from one `query` of `poller`.
fn claude(poller: &QuotaPoller, fetch: QuotaFetch) -> QuotaReport {
    let mut reports = poller.query(&["Claude"], OsStr::new(""), fetch);
    reports
        .remove("Claude")
        .expect("query answers for every name")
}

#[test]
fn poller_drops_the_result_of_a_probe_that_a_newer_one_replaced() {
    let (poller, started, release) = gated_poller();
    let poller = poller.with_loading_timeout(Duration::ZERO);

    assert_eq!(
        claude(&poller, QuotaFetch::Cached).status,
        QuotaStatus::Loading
    );
    started.recv().unwrap();

    // The first probe is still in flight, and a zero loading timeout lets this poll
    // start a second one.
    let _ = claude(&poller, QuotaFetch::Cached);
    let mut probes = poller.take_probes();
    assert_eq!(probes.len(), 2);
    probes.pop().unwrap().join().unwrap();

    release.send(()).unwrap();
    probes.pop().unwrap().join().unwrap();
    assert_eq!(
        claude(&poller, QuotaFetch::Cached).message.as_deref(),
        Some("call 2"),
        "the replaced first probe finished last and must not overwrite the second"
    );
}

#[test]
fn refresh_keeps_a_probe_in_flight_and_reprobes_a_finished_entry() {
    let (poller, started, release) = gated_poller();

    let _ = claude(&poller, QuotaFetch::Cached);
    started.recv().unwrap();
    let during = claude(&poller, QuotaFetch::Refresh);
    assert_eq!(during.status, QuotaStatus::Loading);

    release.send(()).unwrap();
    poller.join_probes();
    let first = claude(&poller, QuotaFetch::Cached);
    assert_eq!(first.message.as_deref(), Some("call 1"));

    let after = claude(&poller, QuotaFetch::Refresh);
    assert_eq!(after.status, QuotaStatus::Loading);
    poller.join_probes();
    let second = claude(&poller, QuotaFetch::Cached);
    assert_eq!(second.message.as_deref(), Some("call 2"));
}

#[test]
fn poller_preserves_last_ok_quota_during_refresh_and_on_transient_error() {
    let step = Mutex::new(0_u32);
    let poller = QuotaPoller::new(move |_, _| {
        let n = {
            let mut guard = lock(&step);
            *guard += 1;
            *guard
        };
        match n {
            1 => QuotaReport {
                status: QuotaStatus::Ok,
                plan: Some("Max".to_owned()),
                windows: vec![QuotaWindow {
                    label: "5-hour session".to_owned(),
                    short_label: Some("5h".to_owned()),
                    model: None,
                    used_percent: 42.0,
                    resets_at: Some(1_800_000_000),
                    detail: None,
                }],
                credits: None,
                message: None,
                fetched_at: Some(1_795_000_000),
                retry_after: None,
                unverified_unavailable: false,
                is_saved: false,
                needs_action: false,
                retry_at: None,
            },
            2 => QuotaReport::error("Claude usage endpoint returned HTTP 429"),
            3 => QuotaReport {
                status: QuotaStatus::Ok,
                plan: Some("Max".to_owned()),
                windows: vec![QuotaWindow {
                    label: "5-hour session".to_owned(),
                    short_label: Some("5h".to_owned()),
                    model: None,
                    used_percent: 55.0,
                    resets_at: Some(1_800_000_000),
                    detail: None,
                }],
                credits: None,
                message: None,
                fetched_at: Some(1_795_000_300),
                retry_after: None,
                unverified_unavailable: false,
                is_saved: false,
                needs_action: false,
                retry_at: None,
            },
            _ => QuotaReport::unavailable("Session expired"),
        }
    });

    // Initial probe succeeds.
    assert_eq!(
        claude(&poller, QuotaFetch::Cached).status,
        QuotaStatus::Loading
    );
    poller.join_probes();
    let ok = claude(&poller, QuotaFetch::Cached);
    assert_eq!(ok.status, QuotaStatus::Ok);
    assert!((ok.windows[0].used_percent - 42.0).abs() < 1e-6);

    // Refresh starts probe 2 while returning Loading with the previous good snapshot.
    let refreshing = claude(&poller, QuotaFetch::Refresh);
    assert_eq!(refreshing.status, QuotaStatus::Loading);
    assert_eq!(refreshing.plan.as_deref(), Some("Max"));
    assert_eq!(refreshing.windows.len(), 1);
    assert!((refreshing.windows[0].used_percent - 42.0).abs() < 1e-6);
    assert_eq!(refreshing.fetched_at, Some(1_795_000_000));

    // Probe 2 fails transiently (HTTP 429): status is Error with message, but windows survive.
    poller.join_probes();
    let failed = claude(&poller, QuotaFetch::Cached);
    assert_eq!(failed.status, QuotaStatus::Error);
    assert_eq!(
        failed.message.as_deref(),
        Some("Claude usage endpoint returned HTTP 429")
    );
    assert_eq!(failed.plan.as_deref(), Some("Max"));
    assert_eq!(failed.windows.len(), 1);
    assert!((failed.windows[0].used_percent - 42.0).abs() < 1e-6);
    assert_eq!(failed.fetched_at, Some(1_795_000_000));

    // Probe 3 succeeds and updates the cached snapshot.
    let _ = claude(&poller, QuotaFetch::Refresh);
    poller.join_probes();
    let updated = claude(&poller, QuotaFetch::Cached);
    assert_eq!(updated.status, QuotaStatus::Ok);
    assert!((updated.windows[0].used_percent - 55.0).abs() < 1e-6);
    assert_eq!(updated.message, None);

    // Probe 4 returns Unavailable (signed out): clears last_ok windows.
    let _ = claude(&poller, QuotaFetch::Refresh);
    poller.join_probes();
    let unavail = claude(&poller, QuotaFetch::Cached);
    assert_eq!(unavail.status, QuotaStatus::Unavailable);
    assert_eq!(unavail.windows, Vec::new());
}

#[test]
fn poller_respects_cache_ttl_and_shorter_error_ttl() {
    let calls = Arc::new(Mutex::new(0_u32));
    let counter = Arc::clone(&calls);
    let poller = QuotaPoller::new(move |_, _| {
        let mut guard = lock(&counter);
        *guard += 1;
        if *guard == 1 {
            QuotaReport::error("temporary failure")
        } else {
            QuotaReport {
                status: QuotaStatus::Ok,
                plan: None,
                windows: vec![QuotaWindow {
                    label: "5h".to_owned(),
                    short_label: Some("5h".to_owned()),
                    model: None,
                    used_percent: 10.0,
                    resets_at: None,
                    detail: None,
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
        }
    })
    .with_cache_ttls(Duration::from_secs(300), Duration::ZERO);

    // First probe returns Error; with zero error_cache_ttl, the next Cached query retries.
    let _ = claude(&poller, QuotaFetch::Cached);
    poller.join_probes();
    assert_eq!(*lock(&calls), 1);

    let retry = claude(&poller, QuotaFetch::Cached);
    assert_eq!(retry.status, QuotaStatus::Loading);
    poller.join_probes();
    assert_eq!(*lock(&calls), 2);

    // Now that it succeeded, repeated Cached queries within cache_ttl do not re-probe.
    let cached = claude(&poller, QuotaFetch::Cached);
    assert_eq!(cached.status, QuotaStatus::Ok);
    assert_eq!(*lock(&calls), 2);
}

#[test]
fn poller_honors_retry_after_on_rate_limited_errors() {
    let calls = Arc::new(Mutex::new(0_u32));
    let counter = Arc::clone(&calls);
    let poller = QuotaPoller::new(move |_, _| {
        let n = {
            let mut guard = lock(&counter);
            *guard += 1;
            *guard
        };
        match n {
            1 => QuotaReport {
                status: QuotaStatus::Ok,
                plan: Some("Max".to_owned()),
                windows: vec![QuotaWindow {
                    label: "5-hour session".to_owned(),
                    short_label: Some("5h".to_owned()),
                    model: None,
                    used_percent: 33.0,
                    resets_at: Some(1_800_000_000),
                    detail: None,
                }],
                credits: None,
                message: None,
                fetched_at: Some(1_795_000_000),
                retry_after: None,
                unverified_unavailable: false,
                is_saved: false,
                needs_action: false,
                retry_at: None,
            },
            2 => QuotaReport::rate_limited("rate limited", Duration::from_mins(5)),
            _ => QuotaReport::rate_limited("expired cooldown", Duration::ZERO),
        }
    })
    .with_cache_ttls(Duration::from_mins(5), Duration::ZERO);

    // Probe 1 succeeds so `last_ok` is populated.
    let _ = claude(&poller, QuotaFetch::Cached);
    poller.join_probes();
    assert_eq!(*lock(&calls), 1);

    // Probe 2 fails with rate_limited: `store` preserves `last_ok` windows AND `retry_after`.
    let _ = claude(&poller, QuotaFetch::Refresh);
    poller.join_probes();
    assert_eq!(*lock(&calls), 2);

    // Even with zero error_cache_ttl, retry_after keeps Cached from re-probing.
    let cached = claude(&poller, QuotaFetch::Cached);
    assert_eq!(cached.status, QuotaStatus::Error);
    assert_eq!(cached.message.as_deref(), Some("rate limited"));
    assert_eq!(cached.windows.len(), 1);
    assert_eq!(cached.retry_after, Some(Duration::from_mins(5)));
    assert_eq!(*lock(&calls), 2);

    // Explicit Refresh still probes (e.g. after user runs `claude` in a terminal).
    let _ = claude(&poller, QuotaFetch::Refresh);
    poller.join_probes();
    assert_eq!(*lock(&calls), 3);

    // Once retry_after has elapsed (Duration::ZERO), Cached re-probes again.
    let retry = claude(&poller, QuotaFetch::Cached);
    assert_eq!(retry.status, QuotaStatus::Loading);
    poller.join_probes();
    assert_eq!(*lock(&calls), 4);
}

/// A failed check says when it is made again, worked out when it was kept: the provider's
/// cooldown when longer than the poller's own wait, else that wait, from then on. The first
/// ask from that time checks again: the page asks then, and the retry is made on time rather
/// than whenever something next happens to ask (issue #346).
#[test]
fn a_failed_check_says_when_it_is_made_again_and_is_made_again_then() {
    let calls = Arc::new(Mutex::new(0_u32));
    let counter = Arc::clone(&calls);
    let poller = QuotaPoller::new(move |_, _| {
        let n = {
            let mut guard = lock(&counter);
            *guard += 1;
            *guard
        };
        match n {
            1 => QuotaReport::rate_limited("rate limited (HTTP 429)", Duration::from_mins(15)),
            2 => QuotaReport::error("network down"),
            _ => QuotaReport::rate_limited("rate limited again", Duration::ZERO),
        }
    })
    .with_cache_ttls(Duration::from_mins(5), Duration::from_mins(1));

    let before = crate::usage::now_secs();
    let _ = claude(&poller, QuotaFetch::Cached);
    poller.join_probes();
    let limited = claude(&poller, QuotaFetch::Cached);
    let after = crate::usage::now_secs();
    assert_eq!(limited.status, QuotaStatus::Error);
    let at = limited
        .retry_at
        .expect("a failed check says when it is retried");
    assert!((before + 15 * 60..=after + 15 * 60).contains(&at), "{at}");
    assert_eq!(*lock(&calls), 1, "kept until then");

    let said = serde_json::to_value(&limited).unwrap();
    assert_eq!(said["retryAt"], at);

    // The poller's own wait, for a failure that asks for no cooldown.
    let _ = claude(&poller, QuotaFetch::Refresh);
    poller.join_probes();
    let failed = claude(&poller, QuotaFetch::Cached);
    let at = failed.retry_at.expect("retried after the poller's wait");
    assert!(
        at >= before + 60 && at <= crate::usage::now_secs() + 60,
        "{at}"
    );

    // A reading that is no failure says no retry.
    let ok = QuotaPoller::new(|_, _| QuotaReport::unavailable("API key mode"));
    let _ = claude(&ok, QuotaFetch::Cached);
    ok.join_probes();
    assert_eq!(claude(&ok, QuotaFetch::Cached).retry_at, None);

    // Its time come (a zero wait here), the next ask checks again.
    let quick = QuotaPoller::new(|_, _| QuotaReport::rate_limited("429", Duration::ZERO))
        .with_cache_ttls(Duration::from_mins(5), Duration::ZERO);
    let _ = claude(&quick, QuotaFetch::Cached);
    quick.join_probes();
    assert_eq!(
        claude(&quick, QuotaFetch::Cached).status,
        QuotaStatus::Loading
    );
    quick.join_probes();
}

#[test]
fn codex_names_each_window_by_its_length() {
    let window = |mins: u64| serde_json::json!({ "usedPercent": 1.0, "windowDurationMins": mins });
    let labels = |bucket: Value| {
        let mut out = Vec::new();
        collect_codex_bucket(&bucket, None, &mut out);
        out.into_iter().map(|win| win.label).collect::<Vec<_>>()
    };
    assert_eq!(
        labels(serde_json::json!({ "primary": window(45), "secondary": window(2880) })),
        ["45-min window", "2-day window"]
    );
    assert_eq!(
        labels(serde_json::json!({ "primary": window(90), "secondary": window(0) })),
        ["1-hour window", "7-day window"]
    );
}

#[test]
fn codex_lists_per_model_buckets_but_not_a_second_copy_of_the_main_one() {
    let bucket = |used: f64| serde_json::json!({ "primary": { "usedPercent": used } });
    let by_id = serde_json::json!({
        "codex": bucket(10.0),
        "gpt-5": { "limitName": "GPT-5", "primary": { "usedPercent": 20.0 } },
        "o3": { "limitName": "", "primary": { "usedPercent": 30.0 } },
    });
    let labels = |result: Value| {
        let limits = serde_json::json!({ "result": result });
        parse_codex_quota(None, Some(&limits))
            .windows
            .into_iter()
            .map(|win| win.label)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        labels(serde_json::json!({ "rateLimits": bucket(10.0), "rateLimitsByLimitId": by_id })),
        [
            "5-hour window",
            "GPT-5 (5-hour window)",
            "o3 (5-hour window)"
        ]
    );
    assert_eq!(
        labels(serde_json::json!({ "rateLimitsByLimitId": by_id })),
        [
            "codex (5-hour window)",
            "GPT-5 (5-hour window)",
            "o3 (5-hour window)"
        ]
    );
}

#[test]
fn codex_credits_show_when_held_or_unlimited() {
    let credits = |has: bool, unlimited: bool| {
        parse_codex_credits(&serde_json::json!({
            "credits": { "hasCredits": has, "unlimited": unlimited }
        }))
    };
    assert!(credits(false, false).is_none());
    assert!(credits(true, false).is_some_and(|info| !info.unlimited));
    assert!(credits(false, true).is_some_and(|info| info.unlimited));
}

#[test]
fn probe_codex_talks_json_rpc_over_stdio_to_app_server_script() {
    use std::os::unix::fs::PermissionsExt;

    let dir = crate::testing::TempDir::new("codex-app-server");
    let script = dir.path().join("codex");
    fs::write(
        &script,
        concat!(
            "#!/bin/sh\n",
            "saw_initialized=0\n",
            "while IFS= read -r line; do\n",
            "  case \"$line\" in\n",
            "    *'\"method\":\"initialize\"'*)\n",
            "      printf '{\"jsonrpc\":\"2.0\",\"id\":1,",
            "\"result\":{\"userAgent\":\"test\"}}\\n'\n",
            "      ;;\n",
            "    *'\"method\":\"initialized\"'*)\n",
            "      saw_initialized=1\n",
            "      ;;\n",
            "    *'\"method\":\"account/read\"'*)\n",
            "      printf '{\"jsonrpc\":\"2.0\",\"id\":2,",
            "\"result\":{\"authMode\":\"chatgpt\",\"planType\":\"plus\"}}\\n'\n",
            "      ;;\n",
            "    *'\"method\":\"account/rateLimits/read\"'*)\n",
            "      if [ \"$saw_initialized\" = \"1\" ]; then\n",
            "        printf '{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"rateLimits\":",
            "{\"primary\":{\"usedPercent\":33.0,\"windowDurationMins\":300,",
            "\"resetsAt\":1800000000}}}}\\n'\n",
            "      fi\n",
            "      ;;\n",
            "  esac\n",
            "done\n",
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let report = probe_codex(dir.path().as_os_str());
    assert_eq!(report.status, QuotaStatus::Ok, "{report:?}");
    assert_eq!(report.plan.as_deref(), Some("Plus"));
    assert_eq!(report.windows.len(), 1);
    assert!((report.windows[0].used_percent - 33.0).abs() < 1e-6);
}

#[test]
fn probe_codex_reports_the_error_initialize_returned() {
    use std::os::unix::fs::PermissionsExt;

    let dir = crate::testing::TempDir::new("codex-init-error");
    let script = dir.path().join("codex");
    fs::write(
        &script,
        concat!(
            "#!/bin/sh\n",
            "read -r line\n",
            "printf '{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"message\":\"too old\"}}\\n'\n",
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let report = probe_codex(dir.path().as_os_str());
    assert_eq!(report.status, QuotaStatus::Error);
    assert_eq!(report.message.as_deref(), Some("too old"));
}

#[test]
fn a_failed_curl_request_reports_a_fixed_message_not_curl_output() {
    // Nothing listens on port 1, so curl exits with code 7 and an error on stderr.
    let error = curl_json("http://127.0.0.1:1/", &[]).unwrap_err();
    assert_eq!(error, "cannot connect to the provider: check the network");
}

#[test]
fn codex_error_text_is_cut_to_the_bound() {
    let at_bound = "é".repeat(MAX_PROVIDER_TEXT_CHARS);
    let over = format!("{at_bound}x");
    let limits = serde_json::json!({ "id": 3, "error": { "message": over } });
    let report = parse_codex_quota(None, Some(&limits));
    assert_eq!(report.message, Some(format!("{at_bound}…")));

    let limits = serde_json::json!({ "id": 3, "error": { "message": at_bound } });
    let report = parse_codex_quota(None, Some(&limits));
    assert_eq!(report.message.as_deref(), Some(at_bound.as_str()));
}

#[test]
fn a_failed_limits_call_is_an_error_that_keeps_the_last_numbers_not_a_sign_out() {
    for limits in [
        None,
        Some(serde_json::json!({ "id": 3, "error": { "message": "offline" } })),
        Some(serde_json::json!({ "id": 3 })),
    ] {
        let report = parse_codex_quota(None, limits.as_ref());
        assert_eq!(report.status, QuotaStatus::Error, "{limits:?}");
    }

    let report = parse_codex_quota(None, Some(&serde_json::json!({ "id": 3, "error": {} })));
    assert_eq!(
        report.message.as_deref(),
        Some("Codex could not read its rate limits")
    );

    // Signed in: the same failure keeps the last numbers.
    let signed_in = serde_json::json!({ "id": 2, "result": { "account": { "type": "chatgpt" } } });
    let offline = serde_json::json!({ "id": 3, "error": { "message": "offline" } });
    let report = parse_codex_quota(Some(&signed_in), Some(&offline));
    assert_eq!(report.status, QuotaStatus::Error);

    // An account read that names no account is a sign-out: no quota to read.
    let signed_out = serde_json::json!({ "id": 2, "result": { "account": null } });
    let report = parse_codex_quota(Some(&signed_out), Some(&offline));
    assert_eq!(report.status, QuotaStatus::Unavailable, "{report:?}");
    assert!(report.message.unwrap().contains("codex login"));

    // Signed in, with limits that name no window: no quota to read, and no sign-out said.
    let empty = serde_json::json!({ "id": 3, "result": { "rateLimits": null } });
    let report = parse_codex_quota(Some(&signed_in), Some(&empty));
    assert_eq!(report.status, QuotaStatus::Unavailable, "{report:?}");
    assert_eq!(
        report.message.as_deref(),
        Some("Codex reported no active quota windows")
    );

    for billing in [None, Some(serde_json::json!({ "id": 2, "result": null }))] {
        let report = parse_grok_quota(billing.as_ref(), false);
        assert_eq!(report.status, QuotaStatus::Error, "{billing:?}");
    }
}

#[test]
fn curl_quote_keeps_a_hostile_token_inside_one_config_value() {
    let token = "a\"b\\c\nurl = \"https://evil.example\"\r";
    let quoted = curl_quote(token);
    assert_eq!(quoted, r#""a\"b\\c url = \"https://evil.example\" ""#);
    assert!(
        !quoted.contains(['\n', '\r']),
        "a newline would start a new option"
    );
}

#[test]
fn a_probe_s_helper_left_in_its_group_ends_with_it() {
    let output = run_timed(
        Command::new("/bin/sh").args(["-c", "/bin/sleep 30 >/dev/null 2>&1 & echo $!"]),
        None,
        PROBE_TIMEOUT,
    )
    .unwrap();
    let pid = String::from_utf8(output.stdout).unwrap();
    let alive = || {
        Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    };

    let deadline = Instant::now() + Duration::from_secs(5);
    while alive() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!alive(), "the helper {} still runs", pid.trim());
}

#[test]
fn run_timed_handles_helper_holding_stderr_and_detached_grandchild_timeout() {
    // A helper in the probe's process group that inherits stderr (but not stdout) must not
    // turn a successful probe into a false timeout.
    let output = run_timed(
        Command::new("/bin/sh").args(["-c", "/bin/sleep 30 >/dev/null & echo ok"]),
        None,
        Duration::from_secs(2),
    )
    .expect("probe whose helper holds stderr still succeeds");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ok");

    // A grandchild that starts a new session (`setsid`) escapes `kill_group` and keeps
    // stdout open; `run_timed` must return a timeout promptly without hanging on `join()`.
    if std::path::Path::new("/usr/bin/perl").exists() {
        let started = Instant::now();
        let err = run_timed(
            Command::new("/usr/bin/perl").args([
                "-MPOSIX",
                "-e",
                "my $p = fork(); if ($p == 0) { POSIX::setsid(); sleep 2; exit 0; } sleep 2;",
            ]),
            None,
            Duration::from_millis(80),
        )
        .unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "timeout path waited for detached grandchild: {:?}",
            started.elapsed()
        );
    }
}

#[test]
fn a_pipe_held_open_after_a_probe_exits_does_not_turn_its_answer_into_a_timeout() {
    // A helper left with the probe's standard output: the pipe does not end when the
    // probe exits, as when another process inherited it.
    let started = Instant::now();
    let output = run_timed(
        Command::new("/bin/sh").args(["-c", "/bin/sleep 20 & echo said; exit 3"]),
        None,
        Duration::from_secs(10),
    )
    .expect("answered after the grace, not the timeout");
    assert_eq!(output.stdout, b"said\n");
    assert_eq!(output.status.code(), Some(3));
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

#[test]
fn run_timed_says_whether_the_program_did_not_start_or_timed_out() {
    let missing = run_timed(
        &mut Command::new("/nonexistent/postil-test-program"),
        None,
        PROBE_TIMEOUT,
    )
    .unwrap_err();
    assert!(
        missing.starts_with("cannot start /nonexistent/"),
        "{missing}"
    );

    let slow = run_timed(
        Command::new("/bin/sh").args(["-c", "sleep 5"]),
        None,
        Duration::from_millis(50),
    )
    .unwrap_err();
    assert_eq!(slow, "/bin/sh timed out after 50ms");
}

#[test]
fn parses_grok_weekly_quota_credits_and_missing_percent() {
    let weekly = serde_json::json!({
        "id": 2,
        "error": null,
        "result": {
            "config": {
                "creditUsagePercent": 12.0,
                "currentPeriod": {
                    "type": "USAGE_PERIOD_TYPE_WEEKLY",
                    "start": "2026-11-24T08:37:24.596441+00:00",
                    "end": "2026-12-01T08:37:24.596441+00:00"
                },
                "onDemandCap": { "val": 0 },
                "onDemandUsed": { "val": 0 },
                "prepaidBalance": { "val": 0 },
                "isUnifiedBillingUser": true
            },
            "subscription_tier": "SuperGrok Heavy"
        }
    });
    let report = parse_grok_quota(Some(&weekly), false);
    assert_eq!(report.status, QuotaStatus::Ok);
    assert_eq!(report.plan.as_deref(), Some("SuperGrok Heavy"));
    assert_eq!(report.windows.len(), 1);
    assert_eq!(report.windows[0].label, "Weekly window");
    assert!((report.windows[0].used_percent - 12.0).abs() < 1e-6);
    assert!(report.windows[0].resets_at.is_some());
    assert!(report.credits.is_none());

    // On-demand budget cap and used cents convert to USD; omitting creditUsagePercent does
    // not fabricate a 0% window.
    let on_demand = serde_json::json!({
        "id": 2,
        "result": {
            "config": {
                "on_demand_cap": { "val": 5000 },
                "on_demand_used": { "val": 1250 },
                "prepaid_balance": { "val": 900 }
            },
            "subscription_tier": null,
            "subscriptionTier": "  free\ntier  "
        }
    });
    let report = parse_grok_quota(Some(&on_demand), false);
    assert_eq!(report.status, QuotaStatus::Ok);
    assert_eq!(report.plan.as_deref(), Some("Free tier"));
    assert_eq!(report.windows.len(), 0);

    let credits = report.credits.unwrap();
    assert_eq!(credits.label, "On-demand");
    assert_eq!(credits.currency.as_deref(), Some("USD"));
    assert!(!credits.unlimited);
    assert!((credits.used.unwrap() - 12.5).abs() < 1e-6);
    assert!((credits.limit.unwrap() - 50.0).abs() < 1e-6);
    assert!((credits.remaining.unwrap() - 37.5).abs() < 1e-6);

    // Over-limit on-demand spend clamps remaining to 0; prepaid credits parse trimmed strings.
    let over = serde_json::json!({
        "result": { "config": { "onDemandCap": { "val": 1000 }, "onDemandUsed": { "val": 1500 } } }
    });
    let over_credits = parse_grok_quota(Some(&over), false).credits.unwrap();
    assert!((over_credits.remaining.unwrap()).abs() < 1e-6);

    let prepaid = serde_json::json!({
        "result": { "config": { "prepaidBalance": { "val": " 2500 " } } }
    });
    let prepaid_credits = parse_grok_quota(Some(&prepaid), false).credits.unwrap();
    assert_eq!(prepaid_credits.label, "Prepaid credits");
    assert_eq!(prepaid_credits.currency.as_deref(), Some("USD"));
    assert!(!prepaid_credits.unlimited);
    assert!((prepaid_credits.remaining.unwrap() - 25.0).abs() < 1e-6);
}

/// Only a Grok billing error about credentials drops the last reading.
#[test]
fn a_grok_billing_error_keeps_the_last_reading_unless_it_says_signed_out() {
    let blank_err = serde_json::json!({ "id": 2, "error": { "code": -32000, "message": "  " } });
    let internal = serde_json::json!({
        "id": 2,
        "error": {
            "code": -32603,
            "message": "Internal error",
            "data": "Billing service error: Invalid or expired credentials"
        }
    });

    let report = parse_grok_quota(Some(&internal), false);
    assert_eq!(
        report.status,
        QuotaStatus::Unavailable,
        "signed out: no quota"
    );
    assert_eq!(
        parse_grok_quota(Some(&blank_err), false).status,
        QuotaStatus::Unavailable
    );

    // A billing service that failed keeps the last reading, and is asked again soon.
    let upstream = serde_json::json!({
        "id": 2,
        "error": {
            "code": -32603,
            "message": "Internal error",
            "data": "Billing service error: upstream timeout"
        }
    });
    let report = parse_grok_quota(Some(&upstream), false);
    assert_eq!(report.status, QuotaStatus::Error, "{report:?}");
    assert_eq!(
        report.message.as_deref(),
        Some("Billing service error: upstream timeout")
    );
}

#[test]
fn grok_quota_handles_fallbacks_errors_and_api_key_modes() {
    assert_eq!(
        parse_grok_quota(None, false).message.as_deref(),
        Some("Grok did not return billing data")
    );
    assert_eq!(
        parse_grok_quota(Some(&serde_json::json!({ "id": 2, "result": null })), false)
            .message
            .as_deref(),
        Some("Grok did not return billing data")
    );

    let unsupported = serde_json::json!({
        "id": 2,
        "error": { "code": METHOD_NOT_FOUND, "message": "Method not found" }
    });
    assert!(
        parse_grok_quota(Some(&unsupported), false)
            .message
            .unwrap()
            .contains("grok update")
    );

    let blank_err = serde_json::json!({ "id": 2, "error": { "code": -32000, "message": "  " } });
    assert_eq!(
        parse_grok_quota(Some(&blank_err), false).message.as_deref(),
        Some("Not signed in — run `grok login` in a terminal")
    );

    let internal = serde_json::json!({
        "id": 2,
        "error": {
            "code": -32603,
            "message": "Internal error",
            "data": "Billing service error: Invalid or expired credentials"
        }
    });
    let report = parse_grok_quota(Some(&internal), false);
    assert_eq!(
        report.message.as_deref(),
        Some(
            "Billing service error: Invalid or expired credentials — run `grok login` in a \
             terminal"
        )
    );

    let long_msg = "x".repeat(MAX_PROVIDER_TEXT_CHARS + 5);
    let auth_err = serde_json::json!({ "id": 2, "error": { "code": -32000, "message": long_msg } });
    assert_eq!(
        parse_grok_quota(Some(&auth_err), false)
            .message
            .unwrap()
            .chars()
            .count(),
        MAX_PROVIDER_TEXT_CHARS + 1
    );

    // Null primary fields fall back to snake_case / billingPeriodEnd; percent is clamped;
    // overlong plan names are bounded.
    let fallback = serde_json::json!({
        "result": {
            "subscription_tier": "p".repeat(MAX_PROVIDER_TEXT_CHARS + 10),
            "config": {
                "creditUsagePercent": null,
                "credit_usage_percent": 140.0,
                "currentPeriod": null,
                "current_period": { "type": "USAGE_PERIOD_TYPE_MONTHLY", "end": null },
                "billingPeriodEnd": "2026-12-31T00:00:00Z"
            }
        }
    });
    let report = parse_grok_quota(Some(&fallback), false);
    assert_eq!(report.windows[0].label, "Monthly window");
    assert!((report.windows[0].used_percent - 100.0).abs() < 1e-6);
    assert!(report.windows[0].resets_at.is_some());
    assert_eq!(
        report.plan.unwrap().chars().count(),
        MAX_PROVIDER_TEXT_CHARS + 1
    );
    assert_eq!(grok_period_labels(Some("OTHER")), ("Usage window", "lim"));

    // Empty windows/credits matrix over (plan, has_api_key).
    let empty_no_plan = serde_json::json!({ "result": { "config": {} } });
    assert_eq!(
        parse_grok_quota(Some(&empty_no_plan), false)
            .message
            .as_deref(),
        Some("Grok reported no active quota windows")
    );
    assert_eq!(
        parse_grok_quota(Some(&empty_no_plan), true)
            .message
            .as_deref(),
        Some("API key mode — no subscription quota window")
    );
    let empty_with_plan = serde_json::json!({
        "result": { "subscription_tier": "SuperGrok", "config": {} }
    });
    let with_plan = parse_grok_quota(Some(&empty_with_plan), true);
    assert_eq!(with_plan.plan.as_deref(), Some("SuperGrok"));
    assert_eq!(
        with_plan.message.as_deref(),
        Some("Grok reported no active quota windows")
    );
}

#[test]
fn cents_usd_and_probe_agent_boundaries() {
    assert_eq!(cents_usd(None), None);
    assert_eq!(cents_usd(Some(&serde_json::json!({}))), None);
    assert_eq!(cents_usd(Some(&serde_json::json!({ "val": 0 }))), Some(0.0));
    assert_eq!(cents_usd(Some(&serde_json::json!({ "val": -1 }))), None);
    assert_eq!(cents_usd(Some(&serde_json::json!({ "val": "NaN" }))), None);
    assert_eq!(cents_usd(Some(&serde_json::json!({ "val": "inf" }))), None);

    let empty_dir = crate::testing::TempDir::new("quota-empty-path");
    let empty = empty_dir.path().as_os_str();
    assert_eq!(
        probe_agent("Grok", empty).message.as_deref(),
        Some("Grok CLI not found on PATH")
    );
    assert_eq!(
        probe_agent("Antigravity", empty).message.as_deref(),
        Some("Antigravity CLI (`agy`) not found on PATH")
    );
    assert!(
        probe_agent("OpenCode", empty)
            .message
            .unwrap()
            .contains("OpenCode")
    );
    assert_eq!(
        probe_agent("Other", empty).message.as_deref(),
        Some("No provider quota source")
    );
}

#[test]
fn parses_antigravity_usage_groups_orders_5h_before_weekly_and_skips_epoch_zero() {
    let json = r#"{
        "status": "SUCCESS",
        "command": {
            "name": "usage",
            "data": {
                "groups": [
                    {
                        "name": "Gemini Models",
                        "buckets": [
                            {
                                "id": "gemini-weekly",
                                "name": "Weekly Limit Remaining",
                                "window": "weekly",
                                "remaining_fraction": 0.8081,
                                "reset_time": "2026-12-03T07:10:47Z"
                            },
                            {
                                "id": "gemini-5h",
                                "name": "Five Hour Limit Remaining",
                                "window": "5h",
                                "remaining_fraction": 0.6469,
                                "reset_time": "2026-11-26T17:10:47Z"
                            }
                        ]
                    },
                    {
                        "name": "Claude and GPT models",
                        "buckets": [
                            {
                                "id": "3p-weekly",
                                "name": "Weekly Limit Remaining",
                                "window": "weekly",
                                "remaining_fraction": 1,
                                "reset_time": "1970-01-01T00:00:00Z"
                            },
                            {
                                "id": "3p-5h",
                                "name": "Five Hour Limit Remaining",
                                "window": "5h",
                                "remaining_fraction": 1,
                                "reset_time": "1970-01-01T00:00:00Z"
                            }
                        ]
                    }
                ]
            }
        }
    }"#;

    let report = parse_antigravity_quota(json, true);
    assert_eq!(report.status, QuotaStatus::Ok, "{report:?}");
    assert_eq!(report.windows.len(), 4);

    assert_eq!(report.windows[0].label, "Gemini models (5h)");
    assert_eq!(report.windows[0].short_label.as_deref(), Some("5h"));
    assert!(report.windows[0].model.is_none());
    assert!((report.windows[0].used_percent - 35.3).abs() < 1e-6);
    assert!(report.windows[0].resets_at.is_some());

    assert_eq!(report.windows[1].label, "Gemini models (weekly)");
    assert_eq!(report.windows[1].short_label.as_deref(), Some("wk"));
    assert!((report.windows[1].used_percent - 19.2).abs() < 1e-6);
    assert!(report.windows[1].resets_at.is_some());

    assert_eq!(report.windows[2].label, "Claude & GPT (5h)");
    assert!(report.windows[2].short_label.is_none());
    assert_eq!(report.windows[2].model.as_deref(), Some("claude-gpt"));
    assert!((report.windows[2].used_percent).abs() < 1e-6);
    assert!(
        report.windows[2].resets_at.is_none(),
        "epoch 0 means no reset timer started yet"
    );

    assert_eq!(report.windows[3].label, "Claude & GPT (weekly)");
    assert!(report.windows[3].short_label.is_none());
    assert!(report.windows[3].resets_at.is_none());
}

#[test]
fn probe_antigravity_runs_agy_usage_json_and_handles_auth_and_error_states() {
    use std::os::unix::fs::PermissionsExt;

    let dir = crate::testing::TempDir::new("agy-usage");
    let script = dir.path().join("agy");
    fs::write(
        &script,
        concat!(
            "#!/bin/sh\n",
            "if [ \"$1\" != \"-p\" ] || [ \"$2\" != \"/usage\" ] || ",
            "[ \"$3\" != \"--output-format\" ] || [ \"$4\" != \"json\" ]; then exit 2; fi\n",
            "printf 'banner line\\n{\"status\":\"SUCCESS\",\"command\":{\"data\":{\"groups\":",
            "[{\"name\":\"Gemini Models\",\"buckets\":[{\"window\":\"5h\",",
            "\"remaining_fraction\":0.75,\"reset_time\":\"2026-11-26T18:00:00Z\"}]}]}}}\\n'\n",
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let report = probe_antigravity(dir.path().as_os_str());
    assert_eq!(report.status, QuotaStatus::Ok, "{report:?}");
    assert_eq!(report.windows.len(), 1);
    assert_eq!(report.windows[0].short_label.as_deref(), Some("5h"));
    assert!((report.windows[0].used_percent - 25.0).abs() < 1e-6);

    let unauth = parse_antigravity_quota(
        r#"{"status":"ERROR","error":{"message":"Not signed in: run agy login"}}"#,
        false,
    );
    assert_eq!(unauth.status, QuotaStatus::Unavailable);
    assert!(unauth.message.unwrap().contains("agy login"));

    let server_err =
        parse_antigravity_quota(r#"{"status":"ERROR","message":"backend down"}"#, false);
    assert_eq!(server_err.status, QuotaStatus::Error);
    assert_eq!(server_err.message.as_deref(), Some("backend down"));

    // A failed run that says nothing, or names a failed server, keeps the last numbers.
    let unreadable_fail = parse_antigravity_quota("", false);
    assert_eq!(unreadable_fail.status, QuotaStatus::Error);
    let signed_out_text = parse_antigravity_quota("Please log in with agy login\n", false);
    assert_eq!(signed_out_text.status, QuotaStatus::Unavailable);
    let silent = parse_antigravity_quota(r#"{"status":"ERROR"}"#, false);
    assert_eq!(silent.status, QuotaStatus::Error, "{silent:?}");
    let oauth_down = parse_antigravity_quota(
        r#"{"status":"ERROR","message":"OAuth server unavailable"}"#,
        false,
    );
    assert_eq!(oauth_down.status, QuotaStatus::Error, "{oauth_down:?}");
    let unreadable_ok = parse_antigravity_quota("not json", true);
    assert_eq!(unreadable_ok.status, QuotaStatus::Error);

    // JSONL stream with an init event before the usage reply and trailing warning text.
    let jsonl = concat!(
        r#"{"type":"init","session":"s1"}"#,
        "\n",
        r#"{"status":"SUCCESS","command":{"data":{"groups":[{"name":"Gemini Models","buckets":[{"window":"weekly","remaining_fraction":0.5}]}]}}}"#,
        "\ntrailing cleanup note\n",
    );
    let from_jsonl = parse_antigravity_quota(jsonl, true);
    assert_eq!(from_jsonl.status, QuotaStatus::Ok);
    assert!((from_jsonl.windows[0].used_percent - 50.0).abs() < 1e-6);
}

#[test]
fn probe_grok_talks_json_rpc_over_stdio_and_skips_noise_and_requests() {
    use std::os::unix::fs::PermissionsExt;

    let dir = crate::testing::TempDir::new("grok-agent-stdio");
    let script = dir.path().join("grok");
    fs::write(
        &script,
        concat!(
            "#!/bin/sh\n",
            "if [ \"$1\" != \"agent\" ] || [ \"$2\" != \"stdio\" ]; then exit 2; fi\n",
            "case \"$PWD\" in *postil-quota*) ;; *) exit 3 ;; esac\n",
            // As the real Grok does: a billing request that arrives before the
            // `initialize` reply was written fails for want of a sign-in.
            "while IFS= read -r line; do\n",
            "  case \"$line\" in\n",
            "    *'\"method\":\"initialize\"'*)\n",
            "      if read -r -t 1 early; then\n",
            "        printf '{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{\"code\":-32603,",
            "\"message\":\"Internal error\",\"data\":\"no auth context\"}}\\n'\n",
            "      fi\n",
            "      printf '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1},\"error\":null}\\n'\n",
            "      printf '{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"fs/read_text_file\",\"params\":{}}\\n'\n",
            "      printf '%020000d\\n' 0\n",
            "      ;;\n",
            "    *'\"method\":\"_x.ai/billing\"'*)\n",
            "      printf '{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"config\":",
            "{\"creditUsagePercent\":27.5,\"currentPeriod\":{\"type\":\"USAGE_PERIOD_TYPE_DAILY\",",
            "\"end\":\"2026-12-01T00:00:00Z\"}},\"subscription_tier\":\"SuperGrok\"}}\\n'\n",
            "      ;;\n",
            "  esac\n",
            "done\n",
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let report = probe_grok(dir.path().as_os_str());
    assert_eq!(report.status, QuotaStatus::Ok, "{report:?}");
    assert_eq!(report.plan.as_deref(), Some("SuperGrok"));
    assert_eq!(report.windows.len(), 1);
    assert_eq!(report.windows[0].label, "Daily window");
    assert!((report.windows[0].used_percent - 27.5).abs() < 1e-6);
}

#[test]
fn probe_grok_handles_init_refusal_and_fast_exit() {
    use std::os::unix::fs::PermissionsExt;

    let dir = crate::testing::TempDir::new("grok-init-err");
    let script = dir.path().join("grok");
    fs::write(
        &script,
        "#!/bin/sh\nread -r _\nprintf '{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"message\":\"   \"}}\\n'\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let report = probe_grok(dir.path().as_os_str());
    assert_eq!(report.status, QuotaStatus::Error);
    assert_eq!(
        report.message.as_deref(),
        Some("grok agent stdio refused initialize")
    );

    // Immediate exit closes stdin before or during write (`BrokenPipe` safe): a failed
    // call, which keeps the last good numbers, not a missing quota source.
    fs::write(&script, "#!/bin/sh\nexit 0\n").unwrap();
    let fast = probe_grok(dir.path().as_os_str());
    assert_eq!(fast.status, QuotaStatus::Error);
    assert_eq!(
        fast.message.as_deref(),
        Some("Grok did not return billing data")
    );
}

#[test]
fn probe_grok_parses_v2_usage_json_and_does_not_auto_update_when_outdated() {
    use std::os::unix::fs::PermissionsExt;

    // 1. Grok 2.x `grok usage --json` succeeds directly.
    let dir = crate::testing::TempDir::new("grok-v2-usage");
    let script = dir.path().join("grok");
    fs::write(
        &script,
        concat!(
            "#!/bin/sh\n",
            "if [ \"$1\" = \"usage\" ] && [ \"$2\" = \"--json\" ]; then\n",
            "  printf '{\"status\":\"ok\",\"plan\":\"Ultra\",\"period\":\"weekly\",",
            "\"usedPercent\":17.4,\"resetsAt\":\"2026-12-11T10:10:25Z\",",
            "\"payAsYouGo\":{\"mode\":\"unlimited\",\"usedCents\":0}}\\n'\n",
            "  exit 0\n",
            "fi\n",
            "exit 2\n",
        ),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

    let report = probe_grok(dir.path().as_os_str());
    assert_eq!(report.status, QuotaStatus::Ok, "{report:?}");
    assert_eq!(report.plan.as_deref(), Some("Ultra"));
    assert_eq!(report.windows.len(), 1);
    assert_eq!(report.windows[0].label, "Weekly window");
    assert_eq!(report.windows[0].short_label.as_deref(), Some("wk"));
    assert!((report.windows[0].used_percent - 17.4).abs() < 1e-6);
    assert!(report.credits.as_ref().is_some_and(|c| c.unlimited));

    // 2. Outdated CLI returns METHOD_NOT_FOUND -> probe must NOT run `grok update`.
    let dir2 = crate::testing::TempDir::new("grok-auto-update");
    let marker = dir2.path().join("updated");
    let script2 = dir2.path().join("grok");
    fs::write(
        &script2,
        format!(
            concat!(
                "#!/bin/sh\n",
                "if [ \"$1\" = \"update\" ]; then\n",
                "  /usr/bin/touch {marker}\n",
                "  exit 0\n",
                "fi\n",
                "if [ \"$1\" = \"agent\" ] && [ \"$2\" = \"stdio\" ]; then\n",
                "  while IFS= read -r line; do\n",
                "    case \"$line\" in\n",
                "      *'\"method\":\"initialize\"'*)\n",
                "        printf '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{}}}}\\n' ;;\n",
                "      *'\"method\":\"_x.ai/billing\"'*)\n",
                "        printf '{{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{{\"code\":-32601,",
                "\"message\":\"Method not found\"}}}}\\n' ;;\n",
                "    esac\n",
                "  done\n",
                "  exit 0\n",
                "fi\n",
                "exit 2\n",
            ),
            marker = marker.display(),
        ),
    )
    .unwrap();
    fs::set_permissions(&script2, fs::Permissions::from_mode(0o755)).unwrap();

    let report2 = probe_grok(dir2.path().as_os_str());
    assert!(
        !marker.exists(),
        "read-only quota probe must not invoke grok update"
    );
    assert_eq!(report2.status, QuotaStatus::Unavailable, "{report2:?}");
    assert!(
        report2
            .message
            .as_deref()
            .is_some_and(|m| m.contains("grok update")),
        "{report2:?}"
    );
}

#[test]
fn cached_max_used_percent_prefers_primary_windows_without_probing() {
    let poller = QuotaPoller::new(|name, _| match name {
        "Claude" => QuotaReport {
            status: QuotaStatus::Ok,
            plan: None,
            windows: vec![
                QuotaWindow {
                    label: "5h".to_owned(),
                    short_label: Some("5h".to_owned()),
                    model: None,
                    used_percent: 62.0,
                    resets_at: None,
                    detail: None,
                },
                QuotaWindow {
                    label: "Opus".to_owned(),
                    short_label: None,
                    model: Some("opus".to_owned()),
                    used_percent: 95.0,
                    resets_at: None,
                    detail: None,
                },
            ],
            credits: None,
            message: None,
            fetched_at: Some(1),
            retry_after: None,
            unverified_unavailable: false,
            is_saved: false,
            needs_action: false,
            retry_at: None,
        },
        "Codex" => QuotaReport {
            status: QuotaStatus::Ok,
            plan: None,
            windows: vec![QuotaWindow {
                label: "Weekly".to_owned(),
                short_label: Some("wk".to_owned()),
                model: None,
                used_percent: 84.0,
                resets_at: None,
                detail: None,
            }],
            credits: None,
            message: None,
            fetched_at: Some(1),
            retry_after: None,
            unverified_unavailable: false,
            is_saved: false,
            needs_action: false,
            retry_at: None,
        },
        _ => QuotaReport::unavailable("none"),
    });

    // Before any probe, cache is empty and does not trigger probes.
    assert!(
        poller
            .cached_max_used_percent(&["Claude", "Codex"])
            .is_none()
    );

    let _ = poller.query(&["Claude", "Codex"], OsStr::new(""), QuotaFetch::Refresh);
    poller.join_probes();

    // Primary window of Claude is 62% (ignoring 95% secondary model bucket); Codex is 84%.
    let (agent, pct) = poller
        .max_used_percent_at(&["Claude", "Codex"], 100)
        .expect("cached reports present");
    assert_eq!(agent, "Codex");
    assert!((pct - 84.0).abs() < 1e-6);

    let (claude_agent, claude_pct) = poller
        .max_used_percent_at(&["Claude"], 100)
        .expect("claude cached");
    assert_eq!(claude_agent, "Claude");
    assert!((claude_pct - 62.0).abs() < 1e-6);
}

#[test]
fn the_quota_gate_skips_windows_that_reset_and_reports_too_old_to_trust() {
    let window = |label: &str, used_percent: f64, resets_at: Option<u64>| QuotaWindow {
        label: label.to_owned(),
        short_label: Some(label.to_owned()),
        model: None,
        used_percent,
        resets_at,
        detail: None,
    };
    let poller = QuotaPoller::new(move |_, _| QuotaReport {
        status: QuotaStatus::Ok,
        plan: None,
        windows: vec![window("5h", 92.0, Some(1_000)), window("wk", 40.0, None)],
        credits: None,
        message: None,
        fetched_at: Some(900),
        retry_after: None,
        unverified_unavailable: false,
        is_saved: false,
        needs_action: false,
        retry_at: None,
    });

    let _ = poller.query(&["Claude"], OsStr::new(""), QuotaFetch::Refresh);
    poller.join_probes();

    // Before the 5-hour window resets, it is the highest.
    let (_, pct) = poller.max_used_percent_at(&["Claude"], 999).unwrap();
    assert!((pct - 92.0).abs() < 1e-6, "{pct}");

    // Once it has reset its 92% is gone; the weekly window still holds.
    let (_, pct) = poller.max_used_percent_at(&["Claude"], 1_000).unwrap();
    assert!((pct - 40.0).abs() < 1e-6, "{pct}");

    // A report as old as the limit is still acted on; one older is not.
    let limit = GATE_MAX_AGE.as_secs();
    assert!(
        poller
            .max_used_percent_at(&["Claude"], 900 + limit)
            .is_some()
    );
    assert_eq!(poller.max_used_percent_at(&["Claude"], 901 + limit), None);

    // Fetched ten minutes "later" than now: the clock went back, and its age is unknown.
    assert_eq!(poller.max_used_percent_at(&["Claude"], 900 - 600), None);
    let skew = CLOCK_SKEW.as_secs();
    assert!(
        poller
            .max_used_percent_at(&["Claude"], 900 - skew)
            .is_some()
    );

    // The gate reads as of now: a reading just fetched counts.
    let fresh = QuotaPoller::new(|_, _| QuotaReport {
        status: QuotaStatus::Ok,
        plan: None,
        windows: vec![QuotaWindow {
            label: "wk".to_owned(),
            short_label: Some("wk".to_owned()),
            model: None,
            used_percent: 70.0,
            resets_at: None,
            detail: None,
        }],
        credits: None,
        message: None,
        fetched_at: Some(now_secs()),
        retry_after: None,
        unverified_unavailable: false,
        is_saved: false,
        needs_action: false,
        retry_at: None,
    });
    let _ = fresh.query(&["Codex"], OsStr::new(""), QuotaFetch::Refresh);
    fresh.join_probes();
    let (agent, pct) = fresh.cached_max_used_percent(&["Codex"]).unwrap();
    assert_eq!(agent, "Codex");
    assert!((pct - 70.0).abs() < 1e-6, "{pct}");

    // Fail-closed quota gate: unprobed live provider requires refresh, custom agents pass,
    // and stale cached reports require refresh instead of failing open.
    let empty = QuotaPoller::new(|_, _| QuotaReport::unavailable("unused"));
    assert_eq!(
        empty.check_gate(&["Claude", "Codex"], 80.0),
        QuotaGate::NeedsRefresh(vec!["Claude".to_owned(), "Codex".to_owned()])
    );
    assert_eq!(empty.check_gate(&["Fake"], 80.0), QuotaGate::Allowed);
    assert_eq!(fresh.check_gate(&["Codex"], 80.0), QuotaGate::Allowed);
    assert!(matches!(
        fresh.check_gate(&["Codex"], 60.0),
        QuotaGate::OverLimit { agent, used_percent }
            if agent == "Codex" && (used_percent - 70.0).abs() < 1e-6
    ));

    // Verified Unavailable allows autopilot; unverified Unavailable and Error fail closed.
    let verified_unavail = QuotaPoller::new(|_, _| QuotaReport::unavailable("API key"));
    let _ = verified_unavail.query(&["Claude"], OsStr::new(""), QuotaFetch::Refresh);
    verified_unavail.join_probes();
    assert_eq!(
        verified_unavail.check_gate(&["Claude"], 80.0),
        QuotaGate::Allowed
    );

    let unverified_unavail =
        QuotaPoller::new(|_, _| QuotaReport::unavailable_unverified("lock timeout"));
    let _ = unverified_unavail.query(&["Claude"], OsStr::new(""), QuotaFetch::Refresh);
    unverified_unavail.join_probes();
    assert_eq!(
        unverified_unavail.check_gate(&["Claude"], 80.0),
        QuotaGate::NeedsRefresh(vec!["Claude".to_owned()])
    );

    let errored = QuotaPoller::new(|_, _| QuotaReport::error("rate limited"));
    let _ = errored.query(&["Codex"], OsStr::new(""), QuotaFetch::Refresh);
    errored.join_probes();
    assert_eq!(
        errored.check_gate(&["Codex"], 80.0),
        QuotaGate::NeedsRefresh(vec!["Codex".to_owned()])
    );
}

/// A failed first check after a restart still shows what was last read, less what has reset since,
/// and Autopilot does not act on it.
#[test]
fn the_last_reading_outlives_a_restart() {
    let dir = crate::testing::TempDir::new("quota-saved");
    let file = dir.path().join("quota.json");
    let now = now_secs();
    let window = |label: &str, resets_at| QuotaWindow {
        label: label.to_owned(),
        short_label: Some(label.to_owned()),
        model: None,
        used_percent: 40.0,
        resets_at,
        detail: None,
    };
    let mut read = QuotaReport::ok(
        None,
        vec![
            window("wk", Some(now + 900)),
            window("1d", Some(now - 1)),
            window("5h", None),
            window("mo", None),
        ],
        None,
    );
    read.fetched_at = Some(now - 6 * 3600);

    let ask = |report: QuotaReport| {
        let poller = QuotaPoller::new(move |_, _| report.clone()).keeping(Some(file.clone()));
        poller.query(&["Claude"], OsStr::new(""), QuotaFetch::Cached);
        poller.join_probes();

        (
            poller.cached("Claude").unwrap(),
            poller.check_gate(&["Claude"], 90.0),
        )
    };
    // Read a moment ago, perhaps of another account: shown, and not acted on.
    let (_, gate) = ask(QuotaReport::ok(None, vec![window("wk", None)], None));
    assert_eq!(gate, QuotaGate::Allowed);
    let (failed, gate) = ask(QuotaReport::error("offline"));
    assert_eq!(failed.windows.len(), 1);
    assert_eq!(gate, QuotaGate::NeedsRefresh(vec!["Claude".to_owned()]));

    ask(read);

    let (failed, _) = ask(QuotaReport::error("offline"));
    assert_eq!(failed.status, QuotaStatus::Error);
    let labels: Vec<&str> = failed.windows.iter().map(|w| w.label.as_str()).collect();
    assert_eq!(labels, ["wk", "mo"]);
    assert_eq!(failed.fetched_at, Some(now - 6 * 3600));

    // Signed out, there is nothing to show at the next start.
    let poller = QuotaPoller::new(|_, _| QuotaReport::unavailable("Not signed in"))
        .keeping(Some(file.clone()));
    poller.query(&["Claude"], OsStr::new(""), QuotaFetch::Cached);
    poller.join_probes();
    assert_eq!(ask(QuotaReport::error("offline")).0.windows, []);

    fs::write(&file, "{ not JSON").unwrap();
    assert_eq!(ask(QuotaReport::error("offline")).0.windows, []);
}

/// Only what the engineer can mend marks the agent in the top bar: not an API key, a plan without
/// windows, or a call that failed.
#[test]
fn a_check_only_the_engineer_can_mend_needs_action() {
    let codex = |message: &str| {
        let account =
            serde_json::json!({ "id": 2, "result": { "account": { "type": "chatgpt" } } });
        let limits = serde_json::json!({ "id": 3, "error": { "message": message } });

        parse_codex_quota(Some(&account), Some(&limits))
    };
    let refused = codex("Your refresh token was revoked. Please sign in again.");
    assert_eq!(refused.status, QuotaStatus::Error, "keeps the last reading");
    assert!(refused.needs_action);
    assert!(refused.message.unwrap().contains("`codex login`"));
    assert!(!codex("error sending request").needs_action);

    let codex_out = serde_json::json!({ "id": 2, "result": { "account": null } });
    assert!(parse_codex_quota(Some(&codex_out), None).needs_action);
    let own = serde_json::json!({
        "id": 2, "result": { "account": null, "requiresOpenaiAuth": false }
    });
    assert!(!parse_codex_quota(Some(&own), None).needs_action);
    let codex_key = serde_json::json!({ "id": 2, "result": { "authMode": "apikey" } });
    assert!(!parse_codex_quota(Some(&codex_key), None).needs_action);

    assert!(parse_antigravity_quota("Please log in with agy login", false).needs_action);
    assert!(!parse_antigravity_quota("", false).needs_action);
    let agy = parse_antigravity_quota(r#"{"status":"ERROR","error":"Not logged in."}"#, false);
    assert_eq!(
        agy.message.as_deref(),
        Some("Not logged in — run `agy login` in a terminal")
    );
    assert!(!parse_antigravity_quota("{\"status\":\"SUCCESS\"}", true).needs_action);

    let grok = |reply: serde_json::Value, has_api_key| {
        parse_grok_usage_cli(&reply, has_api_key)
            .unwrap()
            .needs_action
    };
    let unavailable = serde_json::json!({ "status": "unavailable" });
    assert!(grok(unavailable.clone(), false));
    assert!(!grok(unavailable, true), "an API key needs no sign-in");
    let no_plan = serde_json::json!({ "status": "unavailable", "message": "No plan on this team" });
    assert!(!grok(no_plan, false));

    let billing = serde_json::json!({ "id": 2, "error": { "message": "Invalid credentials" } });
    let refused = parse_grok_quota(Some(&billing), false);
    assert!(refused.needs_action);
    assert_eq!(
        refused.message.as_deref(),
        Some("Invalid credentials — run `grok login` in a terminal")
    );
    let old = serde_json::json!({ "id": 2, "error": { "code": METHOD_NOT_FOUND } });
    assert!(parse_grok_quota(Some(&old), false).needs_action);
    assert!(!parse_grok_quota(Some(&old), true).needs_action);
    assert!(!parse_grok_quota(Some(&billing), true).needs_action);
}

/// The mark stays while the next check runs, which comes as soon as a failed one's, and goes with
/// the first reading.
#[test]
fn needing_action_lasts_until_a_check_gets_through() {
    let calls = Arc::new(Mutex::new(0_u32));
    let counter = Arc::clone(&calls);
    let poller = QuotaPoller::new(move |_, _| {
        let mut calls = lock(&counter);
        *calls += 1;
        if *calls == 1 {
            QuotaReport::signed_out("Not signed in")
        } else {
            QuotaReport::ok(None, Vec::new(), None)
        }
    })
    .with_cache_ttls(Duration::from_hours(1), Duration::ZERO);
    let ask = || {
        poller
            .query(&["Claude"], OsStr::new(""), QuotaFetch::Cached)
            .remove("Claude")
            .unwrap()
    };

    assert!(!ask().needs_action, "not known yet");
    poller.join_probes();
    let signed_out = poller.cached("Claude").unwrap();
    assert!(signed_out.needs_action);
    assert!(signed_out.retry_at.is_some());

    let checking = ask();
    assert_eq!(checking.status, QuotaStatus::Loading);
    assert!(checking.needs_action);
    assert_eq!(checking.message.as_deref(), Some("Not signed in"));

    poller.join_probes();
    let read = ask();
    assert_eq!(read.status, QuotaStatus::Ok);
    assert!(!read.needs_action);
}
