use std::os::unix::ffi::OsStringExt;

use super::*;

#[test]
fn a_pipe_held_open_after_a_command_exits_does_not_turn_its_answer_into_a_timeout() {
    // A helper left with the command's standard output and error: the pipes do not end
    // when the command exits, as when another process inherited them.
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "/bin/sleep 20 & echo said; exit 3"]);

    let started = Instant::now();
    let outcome = run(command, Duration::from_secs(10), &Mutex::default());
    assert!(
        matches!(&outcome, Outcome::Exited { code: Some(3), stdout, .. } if stdout == "said"),
        "{outcome:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "answered after the grace, not the timeout: {:?}",
        started.elapsed()
    );
}

const FILE: &str = "hippius-mem/hippius-mem.toml";

#[test]
fn the_engineer_s_own_value_wins_then_xdg_then_home() {
    let cwd = Some(Path::new("/launch"));
    let config = user_config_from(
        Some(OsString::from("/mine.toml")),
        Some(OsString::from("/xdg")),
        Some(OsString::from("/home")),
        cwd,
    );
    assert_eq!(config, Ok(PathBuf::from("/mine.toml")));

    let config = user_config_from(
        None,
        Some(OsString::from("/xdg")),
        Some(OsString::from("/home")),
        cwd,
    );
    assert_eq!(config, Ok(Path::new("/xdg").join(FILE)));

    // Blank counts as unset, as hippius-mem reads it.
    let config = user_config_from(
        Some(OsString::from(" ")),
        Some(OsString::from("")),
        Some(OsString::from("/home")),
        cwd,
    );
    assert_eq!(config, Ok(Path::new("/home/.config").join(FILE)));
}

#[test]
fn a_relative_value_never_names_a_file_in_the_repository() {
    let cwd = Some(Path::new("/launch"));
    let config = user_config_from(
        Some(OsString::from("mine.toml")),
        None,
        Some(OsString::from("/home")),
        cwd,
    );
    assert_eq!(config, Ok(PathBuf::from("/launch/mine.toml")));

    let config = user_config_from(
        None,
        Some(OsString::from("xdg")),
        Some(OsString::from("/home")),
        cwd,
    );
    assert_eq!(config, Ok(Path::new("/home/.config").join(FILE)));

    let error = user_config_from(
        Some(OsString::from("mine.toml")),
        None,
        Some(OsString::from("/home")),
        None,
    )
    .unwrap_err();
    assert!(error.contains("set it to an absolute path"), "{error}");

    let error = user_config_from(
        None,
        Some(OsString::from("xdg")),
        Some(OsString::from("home")),
        cwd,
    )
    .unwrap_err();
    assert!(error.contains("cannot tell where"), "{error}");
}

#[test]
fn no_home_and_a_path_that_is_not_utf_8_are_refused() {
    let cwd = Some(Path::new("/launch"));
    let error = user_config_from(None, None, None, cwd).unwrap_err();
    assert!(error.contains("set HOME"), "{error}");

    let latin1 = Some(OsString::from_vec(b"/caf\xe9.toml".to_vec()));
    let error = user_config_from(latin1, None, Some(OsString::from("/home")), cwd).unwrap_err();
    assert!(error.contains("is not UTF-8"), "{error}");
}

#[test]
fn parse_backend_toml_respects_sections_and_quoted_hashes() {
    let toml = r#"
storage = "local"
[embedding]
endpoint = "https://embed.example.com"
[profiles.prod]
bucket = "wrong-profile-bucket"
[s3]
storage = "s3"
bucket = "team-vault#1" # trailing comment
endpoint = "https://s3.hippius.com"
"#;
    let info = parse_backend_toml(toml, None);
    assert_eq!(info.kind, BackendKind::S3);
    assert_eq!(info.bucket.as_deref(), Some("team-vault#1"));
    assert_eq!(info.endpoint.as_deref(), Some("https://s3.hippius.com"));
}

#[test]
fn parse_cli_recall_validates_ids_and_scans_multiple_mem_tokens() {
    let json = r#"{"pointers":[
            {"id":"not-a-mem-id","summary":"skip me","weak":false},
            {"id":"mem_01J00000000000000000000001","summary":"Valid hit","weak":false},
            {"id":"mem_01J00000000000000000000001","summary":"Duplicate","weak":false},
            {"id":"mem_01J00000000000000000000002","summary":"   ","weak":false}
        ]}"#;
    let hits = parse_cli_recall(json);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].summary, "Valid hit");

    let text = "mem_pool mention before mem_01J00000000000000000000003: Always hold lock first\n";
    let text_hits = parse_cli_recall(text);
    assert_eq!(text_hits.len(), 1);
    assert_eq!(text_hits[0].id, "mem_01J00000000000000000000003");
    assert_eq!(text_hits[0].summary, "Always hold lock first");

    assert!(validate_cli_arg("bucket", "--evil", true).is_err());
    assert!(validate_cli_arg("bucket", "ok\nline2", true).is_err());
    assert!(validate_cli_arg("bucket", "my-bucket", true).is_ok());
}

/// One query with many hits does not push out another query's best: the review takes
/// every query's first, then every query's second, each memory once, strong ones only.
#[test]
fn a_review_takes_each_query_s_best_first() {
    let recall = |pointers: &[(&str, bool)]| -> Recall {
        let pointers: Vec<_> = pointers
            .iter()
            .map(|(id, weak)| {
                serde_json::json!({ "id": id, "summary": "s", "weak": weak,
                                        "author": "a", "updated": 1 })
            })
            .collect();
        serde_json::from_value(serde_json::json!({ "pointers": pointers })).unwrap()
    };
    let recalls = [
        recall(&[("mem_01A", false), ("mem_01B", false), ("mem_01C", false)]),
        recall(&[("mem_01W", true), ("mem_01D", false)]),
        recall(&[("mem_01E", false), ("mem_01A", false), ("not an id", false)]),
    ];
    let ids: Vec<String> = strong_by_rank(&recalls)
        .into_iter()
        .map(|id| id.0)
        .collect();
    assert_eq!(ids, ["mem_01A", "mem_01D", "mem_01E", "mem_01B", "mem_01C"]);
}

#[test]
fn the_kept_save_endings_stop_at_their_cap_oldest_first() {
    let job = |n: usize| RememberJob {
        note: None,
        note_type: NoteType::Decision,
        summary: format!("s{n}"),
        body: String::new(),
        repo: "global".to_owned(),
        path: None,
        force: false,
    };

    let ending = |error: &str| (Instant::now(), Err(error.to_owned()));

    let mut kept = Calls::default().remembered;
    for n in 0..=REMEMBERED_CAP {
        kept.insert(job(n), ending(""));
    }

    // Kept again under the same key, an ending is not counted twice.
    kept.insert(job(REMEMBERED_CAP), ending("again"));
    assert_eq!(kept.len(), REMEMBERED_CAP);
    assert!(kept.get(&job(0)).is_none());
    assert!(kept.get(&job(1)).is_some());

    // One read makes room for one more, so the oldest stays.
    assert!(kept.take(&job(2)).is_some());
    kept.insert(job(0), ending(""));
    assert_eq!(kept.len(), REMEMBERED_CAP);
    assert!(kept.get(&job(1)).is_some());
}

/// Two reviews of the same work each wait on their own answer, so each is queued; a full
/// queue drops a page's recall to make room, never a review's.
#[test]
fn every_review_s_recall_is_queued_and_never_dropped() {
    let review = |id| {
        let (reply, _answer) = mpsc::sync_channel(1);
        Task::Review(ReviewRecall {
            queries: vec!["secret prompt".to_owned(), "a.txt".to_owned()],
            asker: Asker {
                id,
                reply,
                cancelled: Arc::new(AtomicBool::new(false)),
            },
        })
    };

    let mut calls = Calls::default();
    assert!(calls.enqueue(review(1)));
    assert!(calls.enqueue(review(2)));
    assert!(calls.enqueue(review(2)), "the same one is queued once");
    assert_eq!(calls.queue.len(), 2);

    let recall = |n: usize| {
        Task::Recall(Query {
            text: format!("q{n}"),
            file: None,
        })
    };

    for n in 2..QUEUE_CAP {
        assert!(calls.enqueue(recall(n)));
    }
    assert!(calls.enqueue(review(3)), "a recall makes room");
    let reviews = calls
        .queue
        .iter()
        .filter(|task| matches!(task, Task::Review(_)))
        .count();
    assert_eq!((calls.queue.len(), reviews), (QUEUE_CAP, 3));

    let shown = format!("{:?}", review(4));
    assert!(
        shown.contains("id: 4") && shown.contains("queries: 2"),
        "{shown}"
    );
    assert!(!shown.contains("secret"), "{shown}");
}
