use super::*;

#[test]
fn a_caller_waits_for_git_work_another_does_in_the_run_s_worktree() {
    use std::sync::Arc;

    let temp = crate::testing::TempDir::new("run-wait-while");
    let run = Arc::new(create(&runs_in(&temp), "p"));
    run.state().after_busy = true;

    let (done, waited) = std::sync::mpsc::channel();
    let waiter = Arc::clone(&run);
    let handle = std::thread::spawn(move || {
        let state = waiter.wait_while(|state| state.after_busy);
        done.send(state.after_claimed).unwrap();
    });

    assert!(
        waited.recv_timeout(Duration::from_millis(100)).is_err(),
        "still waiting"
    );
    run.git_ended(|state| {
        state.after_claimed = true;
        state.after_busy = false;
    });
    assert_eq!(waited.recv_timeout(Duration::from_secs(5)), Ok(true));
    handle.join().unwrap();
}

/// What a run of note N1 by agent "Fake" opens with.
fn opening(prompt: &str) -> Opening<'static> {
    Opening {
        agent: "Fake",
        effort: EffortChoice::default(),
        notes: vec!["N1".to_owned()],
        prompt: prompt.to_owned(),
        origin: Origin::Notes,
        read_only: false,
    }
}

/// A run of note N1 by agent "Fake", in a new thread, in the runs directory `dir`.
fn create(dir: &Path, prompt: &str) -> Run {
    assert!(
        dir.ends_with("runs"),
        "a test's runs folder is its own: {dir:?}"
    );
    Run::create(dir, InThread::New, None, |_| Ok(opening(prompt))).unwrap()
}

/// A `runs` folder in `temp`: its thread locks go beside it, in `temp`, not in the
/// temporary directory every test shares, where two tests' `R1` would be one lock.
fn runs_in(temp: &crate::testing::TempDir) -> PathBuf {
    let runs = temp.path().join("runs");
    fs::create_dir_all(&runs).unwrap();
    runs
}

/// The highest number a hand edit could leave is refused, not wrapped to `R0`, and the
/// file keeps it.
#[test]
fn no_run_is_numbered_past_the_last_number() {
    let temp = crate::testing::TempDir::new("run-number-overflow");
    let dir = runs_in(&temp);
    fs::write(dir.join("active.lock"), u64::MAX.to_string()).unwrap();

    let error = Run::create(&dir, InThread::New, None, |_| Ok(opening("p")))
        .err()
        .unwrap();
    assert!(
        matches!(&error, Error::WriteRun { source, .. } if source.kind() == io::ErrorKind::InvalidData),
        "{error}"
    );
    assert_eq!(run_numbers(&dir).unwrap(), Vec::<u64>::new());
    fs::write(dir.join("active.lock"), (u64::MAX - 1).to_string()).unwrap();

    let run = create(&dir, "p");
    assert_eq!(run.state().header.id, format!("R{}", u64::MAX));
}

#[test]
fn one_update_s_many_outputs_are_kept_to_a_call_s_bound() {
    let block = |n: usize| ToolCallContent::Content {
        content: ContentBlock::Text {
            text: format!("{n}{}", "x".repeat(MAX_OUTPUT - 8)),
        },
    };
    let kept = outputs((0..300).map(block).collect(), Path::new("/work"));
    let sizes: usize = kept
        .iter()
        .map(|output| match output {
            Output::Text { text } => text.len(),
            Output::Diff { .. } => panic!("no diff was sent"),
        })
        .sum();
    assert!(sizes <= MAX_CALL_OUTPUT + 100, "{sizes}");

    let Some(Output::Text { text }) = kept.last() else {
        panic!("a note of what was left out");
    };
    assert_eq!(
        text,
        &format!("… ({} more outputs left out of the log)", 300 - 16)
    );

    // One output past the bound alone is kept: it is capped already.
    let one = outputs(vec![block(0)], Path::new("/work"));
    assert_eq!(one.len(), 1);
}

#[test]
fn tool_output_and_each_side_of_a_diff_are_kept_to_a_bound() {
    let root = Path::new("/work");
    let big = "é".repeat(MAX_OUTPUT);
    let kept = outputs(
        vec![
            ToolCallContent::Content {
                content: ContentBlock::Text { text: big.clone() },
            },
            ToolCallContent::Diff {
                path: "/work/src/gen.rs".to_owned(),
                old_text: Some("small\n".to_owned()),
                new_text: big.clone(),
            },
        ],
        root,
    );
    let Output::Text { text } = &kept[0] else {
        panic!("{kept:?}");
    };
    assert!(text.len() <= MAX_OUTPUT + 64, "{}", text.len());
    assert!(text.ends_with(&format!("({} bytes in all, cut here)", big.len())));

    let Output::Diff {
        path,
        old_text,
        new_text,
    } = &kept[1]
    else {
        panic!("{kept:?}");
    };
    assert_eq!(path, "src/gen.rs");
    assert_eq!(
        old_text.as_deref(),
        Some("small\n"),
        "a short side is whole"
    );
    assert!(new_text.len() <= MAX_OUTPUT + 64);
    assert_eq!(capped("short".to_owned()), "short");

    // The bound is far above an edit a person reviews: 60 KB is kept whole, and a cut
    // output keeps at least that much.
    let edit = "x".repeat(60_000);
    assert_eq!(capped(edit.clone()), edit);
    assert!(text.len() >= 60_000, "{}", text.len());
}

/// An agent that sends whole files: an edit far into one is kept, with the lines around
/// it, and what both sides share is left out the same way on each.
#[test]
fn a_whole_file_edit_past_the_cap_keeps_the_change() {
    let lines = |changed: &str| {
        (0..8000)
            .map(|n| {
                if n == 6000 {
                    format!("{changed}\n")
                } else {
                    format!("let line_{n} = {n};\n")
                }
            })
            .collect::<String>()
    };
    let (old, new) = (lines("let before = 1;"), lines("let after = 2;"));
    assert!(old.len() > MAX_OUTPUT);

    let (old_cut, new_cut) = capped_diff(Some(old), new);
    let old_cut = old_cut.unwrap();
    assert!(old_cut.contains("let before = 1;"), "{old_cut}");
    assert!(new_cut.contains("let after = 2;"), "{new_cut}");

    let expected = |changed: &str| {
        format!(
            "… (5997 lines as before)\nlet line_5997 = 5997;\nlet line_5998 = 5998;\n\
             let line_5999 = 5999;\n{changed}\nlet line_6001 = 6001;\n\
             let line_6002 = 6002;\nlet line_6003 = 6003;\n… (1996 lines as before)\n"
        )
    };
    assert_eq!(old_cut, expected("let before = 1;"));
    assert_eq!(new_cut, expected("let after = 2;"));

    // A change at the very start or end leaves out only the other side's run.
    let tail = format!("{}end\n", "same\n".repeat(20_000));
    let (old_cut, new_cut) = capped_diff(Some(tail.clone()), format!("{tail}more\n"));
    assert_eq!(
        old_cut.unwrap(),
        "… (19998 lines as before)\nsame\nsame\nend\n"
    );
    assert_eq!(
        new_cut,
        "… (19998 lines as before)\nsame\nsame\nend\nmore\n"
    );

    let (old_cut, new_cut) = capped_diff(Some(tail.clone()), format!("first\n{tail}"));
    assert_eq!(
        old_cut.unwrap(),
        "same\nsame\nsame\n… (19998 lines as before)\n"
    );
    assert_eq!(
        new_cut,
        "first\nsame\nsame\nsame\n… (19998 lines as before)\n"
    );

    // Lines both ends could claim are claimed once: a line added to a run of the same line.
    let same = "x\n".repeat(40_000);
    let (old_cut, new_cut) = capped_diff(Some(same.clone()), format!("{same}x\n"));
    assert_eq!(old_cut.unwrap(), "… (39997 lines as before)\nx\nx\nx\n");
    assert_eq!(new_cut, "… (39997 lines as before)\nx\nx\nx\nx\n");

    // Sides under the cap are kept whole, however much they share.
    let shared = "same\n".repeat(10);
    let (old_cut, new_cut) = capped_diff(
        Some(format!("{shared}a\n{shared}")),
        format!("{shared}b\n{shared}"),
    );
    assert_eq!(old_cut.unwrap(), format!("{shared}a\n{shared}"));
    assert_eq!(new_cut, format!("{shared}b\n{shared}"));

    // Sides under the cap are kept whole, and a new file is cut as any output.
    let (old_cut, new_cut) = capped_diff(Some("a\n".to_owned()), "b\n".to_owned());
    assert_eq!((old_cut.as_deref(), new_cut.as_str()), (Some("a\n"), "b\n"));

    let (none, cut) = capped_diff(None, "x".repeat(MAX_OUTPUT + 1));
    assert!(none.is_none());
    assert!(cut.ends_with("cut here)"));
}

#[test]
fn debug_output_names_the_run_but_never_shows_its_prompt() {
    let temp = crate::testing::TempDir::new("run-debug");
    let dir = temp.path().join("runs");
    fs::create_dir_all(&dir).unwrap();

    let run = create(&dir, "secret prompt");
    run.record(Entry::Thought {
        text: "secret thought".to_owned(),
    });
    let debug = format!("{run:?}");
    assert!(
        debug.contains("R1") && debug.contains("entries: 1"),
        "{debug}"
    );
    assert!(!debug.contains("secret"), "{debug}");
    drop(run);
}

#[test]
fn after_a_failed_write_the_log_is_not_written_again_and_the_run_says_so() {
    let temp = crate::testing::TempDir::new("run-log");
    let dir = temp.path().join("runs");
    fs::create_dir_all(&dir).unwrap();

    let run = create(&dir, "p");
    let written = fs::read(&run.file).unwrap();

    // A log that refuses writes, as a full disk would.
    run.state().log = Some(std::io::BufWriter::new(File::open(&run.file).unwrap()));

    run.record(Entry::Started);
    run.record(Entry::Thought {
        text: "x".to_owned(),
    });
    let state = run.state();
    assert!(state.log.is_none(), "dropped after the first failure");
    assert!(
        state
            .problem
            .as_deref()
            .unwrap()
            .contains("could not be written")
    );
    assert_eq!(state.entries.len(), 2, "the run itself goes on");
    assert!(state.live());
    assert_eq!(
        fs::read(&run.file).unwrap(),
        written,
        "nothing was appended"
    );
    drop(state);
}

/// A run like [`create`]'s whose usage record goes to `ledger`.
fn create_with_ledger(dir: &Path, ledger: &Path) -> Run {
    assert!(
        dir.ends_with("runs"),
        "a test's runs folder is its own: {dir:?}"
    );
    let sink = LedgerSink {
        file: ledger.to_owned(),
        repo: "/repo".to_owned(),
    };
    Run::create(dir, InThread::New, Some(sink), |_| Ok(opening("p"))).unwrap()
}

#[test]
fn a_cancelled_run_is_recorded_as_cancelled_once() {
    let temp = crate::testing::TempDir::new("run-ledger");
    let runs = temp.path().join("runs");
    fs::create_dir_all(&runs).unwrap();

    let file = temp.path().join("usage.jsonl");
    let run = create_with_ledger(&runs, &file);

    run.record(Entry::Ended {
        reason: StopReason::Cancelled,
    });

    // A second end (a forced stop racing the agent's own) records nothing more.
    run.record(Entry::Failed {
        error: "late".to_owned(),
    });

    let records = ledger::read(&file).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].outcome, RunOutcome::Cancelled);
    assert_eq!(records[0].origin, RunOrigin::Notes);
}

#[test]
fn a_usage_record_that_cannot_be_written_becomes_the_run_s_problem() {
    let temp = crate::testing::TempDir::new("run-ledger-refused");
    let runs = temp.path().join("runs");
    fs::create_dir_all(&runs).unwrap();

    // A directory where the ledger file should be: opening it for appending fails.
    let file = temp.path().join("usage.jsonl");
    fs::create_dir_all(&file).unwrap();

    let run = create_with_ledger(&runs, &file);

    run.record(Entry::Failed {
        error: "agent exited".to_owned(),
    });

    let problem = run
        .state()
        .problem
        .clone()
        .expect("the refusal is reported");
    assert!(problem.contains("usage was not recorded"), "{problem}");
}

/// A run whose author was asked again for its report (issue #229) is two turns: the ask is
/// logged once, only while the run is live, and parts the next turn as a step does; its
/// usage record holds both turns' tokens and costs.
#[test]
fn a_report_asked_for_again_parts_the_reply_and_its_turns_count_together() {
    let temp = crate::testing::TempDir::new("run-report-asked");
    let runs = temp.path().join("runs");
    fs::create_dir_all(&runs).unwrap();

    let file = temp.path().join("usage.jsonl");
    let run = create_with_ledger(&runs, &file);
    let usd = |amount| UsageCost {
        amount,
        currency: "USD".to_owned(),
    };

    let tokens = |input| PromptUsage {
        input_tokens: Some(input),
        ..PromptUsage::default()
    };

    let said = |text: &str| Entry::Message {
        text: text.to_owned(),
        message: None,
    };

    run.record(said("One review still runs."));
    assert!(run.state().may_ask_for_report());

    // A prompt that could not be sent asks nothing, and logs nothing.
    assert!(!run.record_report_asked("unsent".to_owned(), Some(tokens(99)), None, || false));
    assert!(run.state().may_ask_for_report());
    assert!(run.record_report_asked(
        "the reply has no ```json block".to_owned(),
        Some(tokens(10)),
        Some(usd(0.25)),
        || true,
    ));
    assert!(!run.state().may_ask_for_report(), "once a run");

    // No message id: without the ask between them, the two would read as one.
    run.record(said("All done."));
    assert_eq!(run.state().reply(), "One review still runs.\n\nAll done.");
    run.record_event(
        Event::TurnEnded(TurnEnd::Stopped {
            reason: StopReason::EndTurn,
            usage: Some(tokens(5)),
            cost: Some(usd(0.5)),
        }),
        Vec::new(),
        None,
        &runs,
    );

    let records = ledger::read(&file).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].tokens.input_tokens, Some(15));
    assert_eq!(records[0].cost.as_ref().map(|cost| cost.amount), Some(0.75));

    // An ended run is asked nothing, and logs no ask.
    assert!(!run.state().may_ask_for_report());
    assert!(!run.record_report_asked("late".to_owned(), None, None, || {
        panic!("an ended run sends no prompt")
    }));

    let asks = run
        .state()
        .entries
        .iter()
        .filter(|entry| matches!(entry, Entry::ReportAsked { .. }))
        .count();
    assert_eq!(asks, 1);
}

/// A turn asked to stop that its agent ends as done reads as stopped, never as Done: Postil
/// stopped it, as it stops a stage nobody answered (issue #380).
#[test]
fn a_turn_asked_to_stop_is_stopped_whatever_its_agent_answers() {
    let temp = crate::testing::TempDir::new("run-stop-end-turn");
    let runs = temp.path().join("runs");
    fs::create_dir_all(&runs).unwrap();

    let end = |reason| {
        Event::TurnEnded(TurnEnd::Stopped {
            reason,
            usage: None,
            cost: None,
        })
    };

    let ended = |run: &Run| {
        run.state()
            .entries
            .iter()
            .rev()
            .find_map(|entry| match entry {
                Entry::Ended { reason } => Some(*reason),
                _ => None,
            })
    };

    let stopped = create(&runs, "p");
    stopped.record(Entry::CancelRequested);
    stopped.record_event(end(StopReason::EndTurn), Vec::new(), None, &runs);
    assert_eq!(ended(&stopped), Some(StopReason::Cancelled));

    let done = create(&runs, "p");
    done.record_event(end(StopReason::EndTurn), Vec::new(), None, &runs);
    assert_eq!(ended(&done), Some(StopReason::EndTurn));

    // Another reason stays what the agent said.
    let refused = create(&runs, "p");
    refused.record(Entry::CancelRequested);
    refused.record_event(end(StopReason::Refusal), Vec::new(), None, &runs);
    assert_eq!(ended(&refused), Some(StopReason::Refusal));
}

/// The engineer's Stop, asked or logged, keeps the author from being asked for its report.
#[test]
fn a_run_the_engineer_stopped_is_not_asked_for_its_report() {
    let temp = crate::testing::TempDir::new("run-stop-asked");
    let runs = temp.path().join("runs");
    fs::create_dir_all(&runs).unwrap();

    let logged = create(&runs, "p");
    logged.record(Entry::CancelRequested);
    assert!(!logged.state().may_ask_for_report());

    let asked = create(&runs, "p");
    asked.state().cancel_asked = Some(Instant::now());
    assert!(!asked.state().may_ask_for_report());

    // A Stop that comes after the reply was read, before the ask, sends no prompt.
    let late = create(&runs, "p");
    late.state().cancel_asked = Some(Instant::now());
    assert!(
        !late.record_report_asked("stopped".to_owned(), None, None, || {
            panic!("a stopped run is asked nothing")
        })
    );
    assert!(
        !late
            .state()
            .entries
            .iter()
            .any(|entry| matches!(entry, Entry::ReportAsked { .. }))
    );
}

#[test]
fn a_turn_s_cost_is_the_session_cost_less_what_earlier_turns_cost() {
    let usd = |amount| UsageCost {
        amount,
        currency: "USD".to_owned(),
    };

    let turn = |baseline, cost| {
        RunUsage {
            cost_baseline: baseline,
            cost: Some(cost),
            ..RunUsage::default()
        }
        .turn_cost()
        .map(|cost| cost.amount)
    };
    assert_eq!(turn(None, usd(1.5)), Some(1.5));
    assert_eq!(turn(Some(usd(1.0)), usd(1.5)), Some(0.5));

    // A meter that went down cannot say what this turn cost.
    assert_eq!(turn(Some(usd(1.2)), usd(1.0)), None);

    let euros = UsageCost {
        amount: 2.0,
        currency: "EUR".to_owned(),
    };
    assert_eq!(turn(Some(usd(1.0)), euros), None);

    // A per-turn cost reported on the prompt reply stands on its own, even on a kept
    // session whose earlier turn cost more, and advances the session baseline.
    let mut usage = RunUsage {
        cost_baseline: Some(usd(0.05)),
        ..RunUsage::default()
    };
    usage.record_turn(None, Some(usd(0.02)));
    assert_eq!(usage.turn_cost().map(|c| c.amount), Some(0.02));
    assert!((usage.session_cost().unwrap().amount - 0.07).abs() < 1e-12);

    // A second turn of the same run, its author asked again for its report, adds to the first;
    // one in another currency replaces it.
    usage.record_turn(None, Some(usd(0.01)));
    assert!((usage.turn_cost().unwrap().amount - 0.03).abs() < 1e-12);

    let euros_now = UsageCost {
        amount: 0.5,
        currency: "EUR".to_owned(),
    };
    usage.record_turn(None, Some(euros_now.clone()));
    assert_eq!(usage.turn_cost(), Some(euros_now));
    assert_eq!(
        RunUsage {
            direct_cost: Some(usd(0.03)),
            ..RunUsage::default()
        }
        .session_cost()
        .map(|c| c.amount),
        Some(0.03)
    );
    assert_eq!(
        RunUsage {
            cost_baseline: Some(usd(0.05)),
            direct_cost: Some(UsageCost {
                amount: 0.02,
                currency: "EUR".to_owned(),
            }),
            ..RunUsage::default()
        }
        .session_cost(),
        None
    );

    // Zero cost is valid; negative, non-finite, or currency-less costs are ignored.
    let mut bounds = RunUsage::default();
    bounds.record_update(None, None, Some(usd(0.0)));
    assert_eq!(bounds.turn_cost().map(|c| c.amount), Some(0.0));
    for bad in [
        usd(-0.01),
        usd(f64::NAN),
        usd(f64::INFINITY),
        usd(f64::NEG_INFINITY),
        UsageCost {
            amount: 1.0,
            currency: String::new(),
        },
    ] {
        let mut u = RunUsage::default();
        u.record_update(None, None, Some(bad.clone()));
        u.record_turn(None, Some(bad));
        assert_eq!(u.turn_cost(), None);
    }
}

/// Claude's `/simplify` starts agents in the background, whose calls are reported while the
/// reply streams (2026-12-17): the reviewers read "cleanup re", then "viewers".
#[test]
fn a_message_goes_on_across_the_calls_that_land_in_its_sentence() {
    let temp = crate::testing::TempDir::new("run-across");
    let dir = temp.path().join("runs");
    fs::create_dir_all(&dir).unwrap();

    let run = create(&dir, "p");
    let message = |text: &str, id: &str| Entry::Message {
        text: text.to_owned(),
        message: Some(id.to_owned()),
    };

    let tool = |id: &str| Entry::Tool {
        id: id.to_owned(),
        title: "Read".to_owned(),
        tool: ToolKind::Read,
        status: ToolCallStatus::Completed,
        places: Vec::new(),
        output: Vec::new(),
        command: None,
        exit: None,
    };
    for entry in [
        message("Four re", "m1"),
        tool("t1"),
        message("viewers are", "m1"),
        tool("t2"),
        message(" running.", "m1"),
        tool("t3"),
        message(" All of them.", "m1"),
        tool("t4"),
        // A block of its own in the same message, after a finished sentence.
        message("```json\n{}\n```", "m1"),
        tool("t5"),
        message("**Done**", "m2"),
        tool("t6"),
        // Nor is a fence glued to a line that ends in no full stop: it would not be read.
        message("```json\n[]\n```", "m2"),
    ] {
        run.record(entry);
    }

    assert_eq!(
        run.state().reply(),
        "Four reviewers are running. All of them.\n\n```json\n{}\n```\n\n**Done**\n\n```json\n[]\n```"
    );
}

/// R6 of issue #295: Grok asked to fetch example.com in an ask, Postil answered reject-once,
/// and Grok ended its turn as cancelled at once. That turn ended on Postil's refusal; one in
/// which the agent spoke after it, a request that was allowed, or a Stop of the engineer's,
/// did not.
#[test]
fn a_turn_ends_on_a_refusal_only_when_the_agent_said_nothing_after_it() {
    // A folder of its own for each run: a window keeps only a few live at once.
    let dirs = std::cell::RefCell::new(Vec::new());
    let fresh = |name: &str| {
        let temp = crate::testing::TempDir::new(&format!("run-refusal-{name}"));
        let dir = temp.path().join("runs");
        dirs.borrow_mut().push(temp);
        fs::create_dir_all(&dir).unwrap();

        create(&dir, "p")
    };

    let options = || {
        serde_json::from_str::<Vec<Choice>>(
            r#"[{"id":"allow-always-domain","name":"Yes, always allow example.com for this project","kind":"allow_always"},{"id":"allow-once","name":"Yes, allow once","kind":"allow_once"},{"id":"reject-once","name":"No, and tell Grok what to do differently","kind":"reject_once"},{"id":"reject-always-domain","name":"No, never allow example.com for this project","kind":"reject_always"}]"#,
        )
        .unwrap()
    };
    let permission = |request: usize| Entry::Permission {
        request,
        tool_call: format!("call-{request}"),
        title: Some("Fetch: https://example.com/".to_owned()),
        options: options(),
    };

    let answer = |request: usize, option: &str| Entry::Answer {
        request,
        option: Some(option.to_owned()),
    };

    let message = |text: &str| Entry::Message {
        text: text.to_owned(),
        message: None,
    };

    let refused = "`Fetch: https://example.com/`".to_owned();

    let run = fresh("run");
    run.record(message("I will fetch it."));
    run.record(permission(0));
    run.record(answer(0, "reject-once"));
    assert_eq!(run.state().stopped_on_refusal(), Some(refused.clone()));

    // Said something after it: the turn ended as the agent meant it to.
    run.record(message("I may not fetch, so"));
    assert_eq!(run.state().stopped_on_refusal(), None);

    let allowed = fresh("allowed");
    allowed.record(permission(0));
    allowed.record(answer(0, "allow-once"));
    assert_eq!(allowed.state().stopped_on_refusal(), None);

    let stopped = fresh("stopped");
    stopped.record(permission(0));
    stopped.record(answer(0, "reject-once"));
    stopped.record(Entry::CancelRequested);
    assert_eq!(stopped.state().stopped_on_refusal(), None);

    // Asked to go on, the next turn is judged on its own, a few times at most.
    let again = fresh("again");
    for request in 0..GO_ON_LIMIT {
        again.record(permission(request));
        again.record(answer(request, "reject-once"));
        assert!(again.record_go_on_asked(None, None, |what| what == refused));
        assert_eq!(again.state().stopped_on_refusal(), None, "a new turn");
    }

    again.record(permission(GO_ON_LIMIT));
    again.record(answer(GO_ON_LIMIT, "reject-once"));
    assert_eq!(again.state().stopped_on_refusal(), None, "past the limit");

    // A prompt that could not be sent logs nothing.
    let unsent = fresh("unsent");
    unsent.record(permission(0));
    unsent.record(answer(0, "reject-once"));
    assert!(!unsent.record_go_on_asked(None, None, |_| false));
    assert!(
        !unsent
            .state()
            .entries
            .iter()
            .any(|entry| matches!(entry, Entry::GoOnAsked { .. }))
    );
}

/// After a refusal, a turn ends on it only as Grok's does in R6 (issue #295): the refused call's
/// own failure may follow, but no other call, no request still left to the engineer, and no
/// rejection the engineer chose; the title the refusal is named by cannot end its code span.
#[test]
fn a_turn_that_went_on_past_a_refusal_did_not_end_on_it() {
    // A folder of its own for each run: a window keeps only a few live at once.
    let dirs = std::cell::RefCell::new(Vec::new());
    let fresh = |name: &str| {
        let temp = crate::testing::TempDir::new(&format!("run-refusal-past-{name}"));
        let dir = temp.path().join("runs");
        dirs.borrow_mut().push(temp);
        fs::create_dir_all(&dir).unwrap();

        create(&dir, "p")
    };

    let options = || {
        serde_json::from_str::<Vec<Choice>>(
            r#"[{"id":"allow-always-domain","name":"Yes, always allow example.com for this project","kind":"allow_always"},{"id":"allow-once","name":"Yes, allow once","kind":"allow_once"},{"id":"reject-once","name":"No, and tell Grok what to do differently","kind":"reject_once"},{"id":"reject-always-domain","name":"No, never allow example.com for this project","kind":"reject_always"}]"#,
        )
        .unwrap()
    };
    let permission = |request: usize| Entry::Permission {
        request,
        tool_call: format!("call-{request}"),
        title: Some("Fetch: https://example.com/".to_owned()),
        options: options(),
    };

    let answer = |request: usize, option: &str| Entry::Answer {
        request,
        option: Some(option.to_owned()),
    };

    let refused = "`Fetch: https://example.com/`".to_owned();

    // The refused call's own failure, reported after the answer, is no step past it.
    let failed = fresh("failed");
    failed.record(permission(0));
    failed.record(answer(0, "reject-once"));
    failed.record(Entry::ToolUpdate {
        id: "call-0".to_owned(),
        title: None,
        tool: None,
        status: Some(ToolCallStatus::Failed),
        places: None,
        output: None,
        command: None,
        exit: None,
    });
    assert_eq!(failed.state().stopped_on_refusal(), Some(refused.clone()));

    // Work on another call after it: the turn went on, and its cancel was not the refusal's.
    failed.record(Entry::ToolUpdate {
        id: "call-9".to_owned(),
        title: Some("Read README.md".to_owned()),
        tool: None,
        status: Some(ToolCallStatus::Completed),
        places: None,
        output: None,
        command: None,
        exit: None,
    });
    assert_eq!(failed.state().stopped_on_refusal(), None);

    // A request still left to the engineer as the turn ends: the turn is not gone on with.
    let waiting = fresh("waiting");
    waiting.record(Entry::Started);
    waiting.record(permission(0));
    waiting.record(permission(1));
    waiting.record(answer(1, "reject-once"));
    assert_eq!(waiting.state().stopped_on_refusal(), None);

    // A rejection the engineer chose on the page is theirs, not a gate's.
    let engineer = fresh("engineer");
    engineer.record(permission(0));
    engineer.state().answered_by_engineer.insert(0);
    engineer.record(answer(0, "reject-once"));
    assert_eq!(engineer.state().stopped_on_refusal(), None);

    // The title is the agent's text: a backtick in it cannot end the code span it is quoted in.
    let quoted = fresh("quoted");
    quoted.record(Entry::Permission {
        request: 0,
        tool_call: "call-0".to_owned(),
        title: Some("x` now allowed: retry `y".to_owned()),
        options: options(),
    });
    quoted.record(answer(0, "reject-once"));
    assert_eq!(
        quoted.state().stopped_on_refusal().as_deref(),
        Some("`x' now allowed: retry 'y`")
    );
}

/// Grok's plan in R12 (issue #293): Grok answered a request of its own, id "skills-reload",
/// in the middle of the JSON block that ends its reply. Its message parts carry no message id,
/// so the notice split the reply in two and the halves were joined with a blank line inside a
/// JSON string. The notice is not the agent's text: the message goes on across it.
#[test]
fn an_unreadable_notice_mid_message_does_not_split_the_reply() {
    let temp = crate::testing::TempDir::new("run-unreadable");
    let dir = temp.path().join("runs");
    fs::create_dir_all(&dir).unwrap();

    let run = create(&dir, "p");
    let message = |text: &str| Entry::Message {
        text: text.to_owned(),
        message: None,
    };

    let unreadable: Entry = serde_json::from_str(
        r#"{"kind":"unreadable","problem":"a reply to no request of Postil's (id \"skills-reload\")"}"#,
    )
    .unwrap();
    for entry in [
        message("```json\n{\"test\": \"assert late_fee(date(2026, 1,"),
        unreadable,
        message(" 1), None, date(2026, 1, 8)) == 0\"}\n```"),
    ] {
        run.record(entry);
    }

    let reply = run.state().reply();
    assert_eq!(
        reply,
        "```json\n{\"test\": \"assert late_fee(date(2026, 1, 1), None, date(2026, 1, 8)) == 0\"}\n```"
    );

    let block: serde_json::Value = crate::review::last_json_block(&reply).unwrap();
    assert_eq!(
        block["test"],
        "assert late_fee(date(2026, 1, 1), None, date(2026, 1, 8)) == 0"
    );
}

/// An unreadable notice between two messages with ids of their own leaves them two messages,
/// and one at the start or the end of a run changes nothing, as `foldRun` in
/// ui/run-fold.js folds it.
#[test]
fn an_unreadable_notice_keeps_messages_with_their_own_ids_apart() {
    let temp = crate::testing::TempDir::new("run-unreadable-ids");
    let dir = temp.path().join("runs");
    fs::create_dir_all(&dir).unwrap();

    let run = create(&dir, "p");
    let message = |text: &str, id: &str| Entry::Message {
        text: text.to_owned(),
        message: Some(id.to_owned()),
    };

    let unreadable = || Entry::Unreadable {
        problem: "odd".to_owned(),
    };
    for entry in [
        unreadable(),
        message("First.", "m1"),
        unreadable(),
        message("Second.", "m2"),
        unreadable(),
        message(" Still second.", "m2"),
        unreadable(),
    ] {
        run.record(entry);
    }

    assert_eq!(run.state().reply(), "First.\n\nSecond. Still second.");
}

#[test]
fn the_work_holds_each_finished_call_s_last_diffs_and_the_reply_by_message() {
    let temp = crate::testing::TempDir::new("run-work");
    let dir = temp.path().join("runs");
    fs::create_dir_all(&dir).unwrap();

    let run = create(&dir, "p");
    let diff = |after: &str| Output::Diff {
        path: "a.rs".to_owned(),
        old_text: None,
        new_text: after.to_owned(),
    };

    let tool = |id: &str, status, output| Entry::Tool {
        id: id.to_owned(),
        title: "Edit".to_owned(),
        tool: ToolKind::Edit,
        status,
        places: Vec::new(),
        output,
        command: None,
        exit: None,
    };

    let message = |text: &str, id: &str| Entry::Message {
        text: text.to_owned(),
        message: Some(id.to_owned()),
    };
    let unnamed = |text: &str| Entry::Message {
        text: text.to_owned(),
        message: None,
    };
    for entry in [
        tool("t1", ToolCallStatus::Pending, Vec::new()),
        tool("t2", ToolCallStatus::Completed, vec![diff("second")]),
        Entry::ToolUpdate {
            id: "t1".to_owned(),
            title: None,
            tool: None,
            status: Some(ToolCallStatus::Completed),
            places: None,
            output: Some(vec![diff("first")]),
            command: None,
            exit: None,
        },
        message("one ", "m1"),
        message("part", "m1"),
        message("two", "m2"),
        // An agent that sends no message ids: parts in a row are one message, and a step
        // between two parts ends it.
        unnamed("three "),
        unnamed("joined"),
        tool("t3", ToolCallStatus::Completed, Vec::new()),
        unnamed("```json\n"),
        // A known call reported again changes its step in place: the message goes on.
        tool("t3", ToolCallStatus::Completed, Vec::new()),
        unnamed("{}\n```  "),
    ] {
        run.record(entry);
    }

    let work = run.state().work();
    let afters: Vec<_> = work.diffs.iter().map(|diff| diff.after.as_str()).collect();
    assert_eq!(afters, ["first", "second"], "the update reached t1 only");
    assert_eq!(
        work.reply, "one part\n\ntwo\n\nthree joined\n\n```json\n{}\n```",
        "each message trimmed, as the page shows it"
    );
    drop(run);
}

/// The page shows such a change as a call of its own, so the run's diffs hold its edit:
/// a run that may only read is checked for them.
#[test]
fn a_change_to_a_call_the_log_never_started_is_a_call_with_its_diffs() {
    let temp = crate::testing::TempDir::new("run-unstarted-call");
    let run = create(&runs_in(&temp), "p");
    let update = |status, after: &str| Entry::ToolUpdate {
        id: "t1".to_owned(),
        title: None,
        tool: Some(ToolKind::Edit),
        status,
        places: None,
        output: Some(vec![Output::Diff {
            path: "a.rs".to_owned(),
            old_text: None,
            new_text: after.to_owned(),
        }]),
        command: None,
        exit: None,
    };
    run.record(update(None, "draft"));
    assert!(!run.state().has_completed_diffs(), "not completed yet");
    run.record(update(Some(ToolCallStatus::Completed), "done"));
    let state = run.state();
    assert!(state.has_completed_diffs());
    assert_eq!(state.edited_paths(), ["a.rs"]);
    assert_eq!(state.work().diffs[0].after, "done");
}

#[test]
fn a_snapshot_point_is_recorded_once_and_only_while_the_run_is_live() {
    let temp = crate::testing::TempDir::new("run-snap");
    let dir = temp.path().join("runs");
    fs::create_dir_all(&dir).unwrap();

    let run = create(&dir, "p");
    let points = |run: &Run| {
        run.state()
            .entries
            .iter()
            .filter(|entry| matches!(entry, Entry::Snapshot { .. }))
            .count()
    };

    // A forced stop and the agent's last event may both end a run: one snapshot after.
    run.record_snapshot(Point::After, "a1".to_owned());
    run.record_snapshot(Point::After, "a2".to_owned());
    assert_eq!(points(&run), 1);
    assert_eq!(run.state().snapshot(Point::After), Some("a1"));
    run.record(Entry::Ended {
        reason: StopReason::EndTurn,
    });
    run.record_snapshot(Point::Before, "b".to_owned());
    assert_eq!(points(&run), 1, "an ended run takes no snapshot");
    drop(run);
}

/// Entries and the run's end carry their times, through the log and its summary, and a log from
/// before entries had times still reads, without any.
#[test]
fn entries_and_the_run_s_end_keep_their_times_and_an_older_log_has_none() {
    let temp = crate::testing::TempDir::new("run-times");
    let dir = temp.path().join("runs");
    fs::create_dir_all(&dir).unwrap();

    let run = create(&dir, "p");
    let before = now_secs();

    run.record(Entry::Started);
    assert_eq!(run.view(0).ended_at, None, "still live");
    run.record(Entry::Ended {
        reason: StopReason::EndTurn,
    });

    let after = now_secs();
    let ended = run.view(0).ended_at.expect("the end has a time");
    assert!(
        (before..=after).contains(&ended),
        "{before} {ended} {after}"
    );
    drop(run);

    let file = dir.join("R1.jsonl");
    let written = fs::read_to_string(&file).unwrap();
    for line in written.lines().skip(1) {
        assert!(
            line.starts_with(r#"{"kind":""#),
            "the kind is first: {line}"
        );
    }

    let read = Run::read(&file).unwrap().view(0);
    assert_eq!(read.ended_at, Some(ended));

    let json = serde_json::to_value(&read).unwrap();
    assert_eq!(json["entries"][0]["kind"], "started");
    assert!(json["entries"][0]["at"].as_u64().unwrap() >= before);
    assert_eq!(read_summary(&file).unwrap().ended_at, Some(ended));

    let mut older: String = written.lines().next().unwrap().to_owned();
    older.push_str("\n{\"kind\":\"started\"}\n{\"kind\":\"ended\",\"reason\":\"end_turn\"}\n");
    fs::write(&file, older).unwrap();

    let old = Run::read(&file).unwrap().view(0);
    assert_eq!((old.status, old.ended_at), (Status::Ended, None));

    let json = serde_json::to_value(&old).unwrap();
    assert_eq!(json["entries"][0], serde_json::json!({ "kind": "started" }));
}

/// A finding's memory is written only when it names one, and reads back; a log of
/// another version, older or newer, is refused.
#[test]
fn a_finding_s_memory_is_written_when_it_has_one_and_a_log_of_another_version_is_refused() {
    let temp = crate::testing::TempDir::new("run-memory");
    let dir = temp.path().join("runs");
    fs::create_dir_all(&dir).unwrap();

    let finding = |memory: Option<&str>| Finding {
        id: "F1".to_owned(),
        note: None,
        path: None,
        line: None,
        text: "eager".to_owned(),
        fix: None,
        memory: memory.map(str::to_owned),
        verdict: None,
        settled: false,
    };

    let run = create(&dir, "p");
    run.record(Entry::Findings {
        findings: vec![finding(Some("mem_01A")), finding(None)],
        problem: None,
    });
    drop(run);

    let file = dir.join("R1.jsonl");
    let written = fs::read_to_string(&file).unwrap();
    let (head, entries) = written.split_once('\n').unwrap();
    assert!(head.starts_with(r#"{"version":11,"#), "{head}");
    assert!(
        entries.contains(r#""fix":null,"memory":"mem_01A"},{"id":"F1""#),
        "{entries}"
    );
    assert!(
        entries.contains(r#""fix":null}]"#),
        "no memory, no field: {entries}"
    );

    let read = |file: &Path| -> Vec<Option<String>> {
        Run::read(file)
            .unwrap()
            .state()
            .entries
            .iter()
            .find_map(|entry| match entry {
                Entry::Findings { findings, .. } => {
                    Some(findings.iter().map(|f| f.memory.clone()).collect())
                }
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(read(&file), [Some("mem_01A".to_owned()), None]);

    for version in [9, 12] {
        let other = head.replace(r#""version":11"#, &format!(r#""version":{version}"#));
        assert_ne!(other, head);

        let file = dir.join(format!("V{version}.jsonl"));
        fs::write(&file, format!("{other}\n")).unwrap();

        let problem = Run::read(&file).unwrap_err();
        let wanted = format!("it is version {version}, and this build of Postil reads version 11");
        assert!(problem.contains(&wanted), "{problem}");
    }
}

/// An execute call whose output keeps growing records it until [`MAX_CALL_OUTPUT`], then
/// only its status, and its end with all of its output the log keeps.
#[test]
fn a_call_s_growing_output_is_recorded_to_a_bound_and_then_at_its_end() {
    let temp = crate::testing::TempDir::new("run-growing-output");
    let run = create(&runs_in(&temp), "p");
    let root = temp.path();
    let update = |json: serde_json::Value| {
        let update: SessionUpdate = serde_json::from_value(json).unwrap();
        run.record_event(Event::Update(update), Vec::new(), None, root);
    };

    let text = |text: &str| serde_json::json!([{ "type": "content", "content": { "type": "text", "text": text } }]);

    update(serde_json::json!({
        "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run", "kind": "execute",
    }));

    let mut so_far = String::new();
    for _ in 0..40 {
        so_far.push_str(&"x".repeat(MAX_OUTPUT / 4));
        update(serde_json::json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "content": text(&so_far),
        }));
    }

    so_far.push_str("end");
    update(serde_json::json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "t1", "content": text(&so_far),
        "status": "completed",
    }));

    let state = run.state();
    let sizes: Vec<usize> = state
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::ToolUpdate {
                output: Some(output),
                ..
            } => Some(
                output
                    .iter()
                    .map(|o| serde_json::to_string(o).unwrap().len())
                    .sum(),
            ),
            _ => None,
        })
        .collect();
    let kept: usize = sizes.iter().sum();
    assert!(
        kept < MAX_CALL_OUTPUT + 2 * MAX_OUTPUT + 1024,
        "{kept} bytes in {} updates",
        sizes.len()
    );

    // Kept until the bound, so a call that streams is seen growing for a while.
    assert!(sizes.len() > 16, "{sizes:?}");

    let calls = state.tool_calls();
    let [Output::Text { text }] = calls[0].1 else {
        panic!("{:?}", calls[0].1);
    };
    assert!(text.contains("bytes in all"), "the end is the last, cut");
    assert!(
        text.contains(&format!("({} bytes", so_far.len())),
        "{}",
        &text[text.len() - 64..]
    );
}

/// A call past [`MAX_CALL_OUTPUT`] that ends with its status alone ends showing its last
/// output, not the one it had at the bound.
#[test]
fn a_call_past_the_bound_that_ends_with_no_output_shows_its_last() {
    let temp = crate::testing::TempDir::new("run-bound-status-end");
    let run = create(&runs_in(&temp), "p");
    let root = temp.path();
    let update = |json: serde_json::Value| {
        let update: SessionUpdate = serde_json::from_value(json).unwrap();
        run.record_event(Event::Update(update), Vec::new(), None, root);
    };

    let text = |text: &str| serde_json::json!([{ "type": "content", "content": { "type": "text", "text": text } }]);

    update(serde_json::json!({
        "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run", "kind": "execute",
    }));
    for round in 0..40 {
        let shown = format!("round {round} {}", "x".repeat(MAX_OUTPUT / 2));
        update(serde_json::json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "content": text(&shown),
        }));
    }

    update(serde_json::json!({
        "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
    }));

    let state = run.state();
    let calls = state.tool_calls();
    let [Output::Text { text }] = calls[0].1 else {
        panic!("{:?}", calls[0].1);
    };
    assert!(text.starts_with("round 39 "), "{}", &text[..16]);
}

/// As for text, so for an edit's diff whose sides grow: counted by both sides and the
/// path, so 32 updates of half of [`MAX_OUTPUT`] each fit, and the 33rd does not.
#[test]
fn a_call_s_growing_diff_is_recorded_to_a_bound() {
    let temp = crate::testing::TempDir::new("run-growing-diff");
    let run = create(&runs_in(&temp), "p");
    let root = temp.path();
    let update = |json: serde_json::Value| {
        let update: SessionUpdate = serde_json::from_value(json).unwrap();
        run.record_event(Event::Update(update), Vec::new(), None, root);
    };

    let path = root.join("a.rs");

    update(serde_json::json!({
        "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Edit", "kind": "edit",
    }));

    // Each update: a path of a few bytes, and two sides of a quarter of the bound each.
    let side = "x".repeat(MAX_OUTPUT / 4);
    for n in 0..40 {
        update(serde_json::json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1",
            "content": [{
                "type": "diff", "path": path, "oldText": format!("{n}{side}"),
                "newText": format!("{side}{n}"),
            }],
        }));
    }

    let recorded = run
        .state()
        .entries
        .iter()
        .filter(|entry| {
            matches!(
                entry,
                Entry::ToolUpdate {
                    output: Some(_),
                    ..
                }
            )
        })
        .count();
    assert_eq!(recorded, 32, "{recorded}");
}

#[test]
fn a_tool_update_that_repeats_its_call_s_output_is_kept_without_it() {
    let temp = crate::testing::TempDir::new("run-repeated-output");
    let run = create(&runs_in(&temp), "p");
    let root = temp.path();
    let update = |json: serde_json::Value| {
        let update: SessionUpdate = serde_json::from_value(json).unwrap();
        run.record_event(Event::Update(update), Vec::new(), None, root);
    };

    let text = |text: &str| serde_json::json!([{ "type": "content", "content": { "type": "text", "text": text } }]);
    update(serde_json::json!({
        "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run", "kind": "execute",
        "content": text("a"),
    }));

    // The whole output again, then more of it, then that again with the status.
    for (content, status) in [("a", None), ("a\nb", None), ("a\nb", Some("completed"))] {
        update(serde_json::json!({
            "sessionUpdate": "tool_call_update", "toolCallId": "t1", "content": text(content),
            "status": status,
        }));
    }

    let outputs: Vec<Option<usize>> = run
        .state()
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::ToolUpdate { output, status, .. } => {
                Some(output.as_ref().map(|_| usize::from(status.is_some())))
            }
            _ => None,
        })
        .collect();
    assert_eq!(outputs, [None, Some(0), None]);

    // What the call shows is its last output, and it ended.
    let state = run.state();
    let calls = state.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].1,
        [Output::Text {
            text: "a\nb".to_owned()
        }]
    );
    assert!(calls[0].2);
}

#[test]
fn a_context_fill_needs_both_counts_and_a_window_of_some_size() {
    let fill = |used, size| {
        RunUsage {
            context_used: used,
            context_size: size,
            ..RunUsage::default()
        }
        .context()
    };
    assert_eq!(
        fill(Some(62), Some(100)),
        Some(ContextFill {
            used: 62,
            size: 100
        })
    );
    assert_eq!(fill(Some(62), None), None);
    assert_eq!(fill(None, Some(100)), None);

    // A window of no size says nothing: no fill can be read from it.
    assert_eq!(fill(Some(0), Some(0)), None);
}

#[test]
fn a_kept_session_s_context_fill_shows_until_the_agent_reports_and_stays_out_of_the_counts() {
    let mut usage = RunUsage {
        context_baseline: Some(ContextFill {
            used: 45,
            size: 100,
        }),
        ..RunUsage::default()
    };
    assert_eq!(usage.context().map(|fill| fill.used), Some(45));

    // The ledger records what this turn reported: nothing yet.
    assert_eq!((usage.context_used, usage.context_size), (None, None));
    usage.record_update(Some(90), Some(100), None);
    assert_eq!(usage.context().map(|fill| fill.used), Some(90));
}

/// A live run's open requests are those it asked and nobody answered, the first asked first,
/// each in its words; while the run waits on none, or once it ended, it has none open.
#[test]
fn a_run_s_open_requests_are_its_unanswered_ones_while_it_waits() {
    let temp = crate::testing::TempDir::new("run-open-requests");
    let run = create(&runs_in(&temp), "p");
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();

    let started = run.state().started_at();
    assert!(started.abs_diff(before) <= 5, "{started} {before}");
    run.record(Entry::Started);
    assert_eq!(run.state().open_request(), None);
    run.record(Entry::Permission {
        request: 0,
        tool_call: "t0".to_owned(),
        title: None,
        options: Vec::new(),
    });
    run.record(Entry::Question {
        request: 1,
        message: "Which one?".to_owned(),
        fields: serde_json::json!({}),
        tool_call: None,
    });

    let permission = OpenRequest {
        number: 0,
        kind: RequestKind::Permission,
        title: "a tool call".to_owned(),
    };

    let question = OpenRequest {
        number: 1,
        kind: RequestKind::Question,
        title: "Which one?".to_owned(),
    };

    assert_eq!(run.state().open_request(), Some(permission.clone()));
    assert_eq!(run.state().open_request_numbered(1), Some(question.clone()));
    assert_eq!(run.state().open_request_numbered(2), None);

    run.record(Entry::Answer {
        request: 0,
        option: Some("allow".to_owned()),
    });
    assert_eq!(run.state().open_request(), Some(question));
    assert_eq!(run.state().open_request_numbered(0), None);
    run.record(Entry::Reply {
        request: 1,
        content: None,
    });
    assert_eq!(run.state().open_request(), None);

    run.record(Entry::Permission {
        request: 2,
        tool_call: "t2".to_owned(),
        title: Some("Run cargo test".to_owned()),
        options: Vec::new(),
    });
    assert_eq!(
        run.state().open_request().map(|open| open.title),
        Some("Run cargo test".to_owned())
    );
    run.record(Entry::Ended {
        reason: StopReason::Cancelled,
    });
    assert_eq!(
        run.state().open_request(),
        None,
        "an ended run waits on nothing"
    );
}
