//! A follow-up reopening its thread's ACP session once the agent that ran the followed run is
//! gone (`run/resume.rs`), against the fake agent in `tests/fake-agent.mjs`, whose sessions
//! of the reopening scenarios outlive its process.

use super::runs::kinds;
use super::*;

/// The fake agent in `scenario`, keeping its sessions in a file of `repo`'s git dir.
pub(super) fn keeping(repo: &TempRepo, scenario: &str) -> String {
    let store = repo.root.join(".git/fake-sessions.json");
    format!("{scenario} {}", store.display())
}

/// Asks run `of` to follow up with `text`, and returns the follow-up once it ended, its id `id`.
pub(super) fn follow_up(
    site: &Site,
    nudges: &mpsc::Receiver<()>,
    of: &str,
    text: &str,
    id: &str,
) -> serde_json::Value {
    let body = serde_json::json!({ "of": of, "text": text }).to_string();
    let (status, body) = post(site, &format!("{RUN}/follow"), &body);
    assert_eq!(status, StatusCode::OK, "{body}");

    wait_for_run(site, nudges, id)
}

/// The words a reopened or kept session gets: the engineer's, then the ask for a report.
fn reminded(words: &str) -> String {
    format!("message:got {words}\n\n{}", crate::report::ASK_AGAIN)
}

/// The session the thread that starts with `first` keeps, as `threads.json` holds it.
pub(super) fn kept_session(repo: &TempRepo, first: &str) -> serde_json::Value {
    let file = repo.root.join(".git/postil/threads.json");
    let record: serde_json::Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    record["threads"]
        .as_array()
        .unwrap()
        .iter()
        .find(|thread| thread["id"] == first)
        .unwrap()["session"]
        .clone()
}

/// A fresh agent's prompt of a follow-up: the thread so far, then the words.
pub(super) fn assert_told_the_thread(run: &serde_json::Value, words: &str) {
    let got = kinds(run)
        .into_iter()
        .find(|kind| kind.starts_with("message:got "))
        .unwrap();
    for part in [
        "its conversation is gone",
        "R1 was asked:\n\nThese are review notes",
        &format!("The engineer now asks:\n\n{words}"),
    ] {
        assert!(got.contains(part), "{part:?} in {got}");
    }
}

/// After a restart, a follow-up reopens the session the followed run ran in, in a new process
/// of the same agent: it gets the engineer's words alone, and the session counts its prompts on.
/// The thread keeps the session with what it was opened under, and the follow-up's run is the
/// one a later follow-up reopens it for.
#[test]
fn after_a_restart_a_follow_up_reopens_the_thread_s_session() {
    let repo = TempRepo::new("resume-restart");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "resumable");
    let (site, nudges) = run_site(&repo, &scenario);
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");

    let session = kept_session(&repo, "R1");
    assert_eq!(session["run"], "R1");
    assert_eq!(session["agent"], "Fake");
    assert_eq!(session["mcp"], false);
    assert_eq!(session["sandboxed"], false);
    assert!(
        session["id"].as_str().unwrap().starts_with("S-"),
        "{session}"
    );
    drop(site);

    let (site, nudges) = run_site(&repo, &scenario);
    let second = follow_up(&site, &nudges, "R1", "and more", "R2");
    assert_eq!(
        kinds(&second)[1..4],
        [
            "message:reopened by session/resume".to_owned(),
            reminded("and more"),
            "message:prompt 2".to_owned()
        ],
        "{second}"
    );
    assert_eq!(second["sessionNotice"], serde_json::Value::Null);

    let again = kept_session(&repo, "R1");
    assert_eq!(again["id"], session["id"], "the same session");
    assert_eq!(again["run"], "R2");

    // The reopened agent is kept like any other: the next follow-up goes straight to it.
    let third = follow_up(&site, &nudges, "R2", "once more", "R3");
    assert_eq!(
        kinds(&third)[1..3],
        [reminded("once more"), "message:prompt 3".to_owned()],
        "{third}"
    );
    assert_eq!(kept_session(&repo, "R1")["run"], "R3");
}

/// An agent that offers only `session/load` has its session reopened with it, and nothing it
/// replays shows in the follow-up.
#[test]
fn a_session_is_loaded_when_the_agent_cannot_resume_it_and_its_replay_is_not_shown() {
    let repo = TempRepo::new("resume-load");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "loadable");
    let (site, nudges) = run_site(&repo, &scenario);
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");
    drop(site);

    let (site, nudges) = run_site(&repo, &scenario);
    let second = follow_up(&site, &nudges, "R1", "and more", "R2");
    let said = kinds(&second);
    assert_eq!(
        said[1..4],
        [
            "message:reopened by session/load".to_owned(),
            reminded("and more"),
            "message:prompt 2".to_owned()
        ],
        "{second}"
    );
    assert!(
        !said
            .iter()
            .any(|kind| kind.contains("replayed") || kind == "unreadable"),
        "{said:?}"
    );
}

/// The window lets the idle agent used least recently go to make room for a third: a follow-up
/// of its thread then reopens its session rather than telling a fresh agent the thread.
#[test]
fn a_follow_up_reopens_the_session_of_an_agent_the_window_let_go() {
    let repo = TempRepo::new("resume-room");
    repo.write("a.txt", "a\nb\nc\n");
    let (site, nudges) = run_site(&repo, &keeping(&repo, "resumable"));
    for line in 1..=3 {
        post_note(&site, "a.txt", line, line, &format!("note {line}"));
        send(&site, &[&format!("N{line}")]);
        wait_for_run(&site, &nudges, &format!("R{line}"));
    }

    let second = follow_up(&site, &nudges, "R1", "still there?", "R4");
    assert_eq!(
        kinds(&second)[1..4],
        [
            "message:reopened by session/resume".to_owned(),
            reminded("still there?"),
            "message:prompt 2".to_owned()
        ],
        "{second}"
    );
}

/// An agent that offers no way to reopen a session keeps none, and a follow-up after a restart
/// tells a fresh agent the thread, as before, with nothing to say about it.
#[test]
fn an_agent_that_cannot_reopen_a_session_keeps_none_and_a_follow_up_starts_fresh() {
    let repo = TempRepo::new("resume-none");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "plain");
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");
    assert_eq!(kept_session(&repo, "R1"), serde_json::Value::Null);
    drop(site);

    let (site, nudges) = run_site(&repo, "plain");
    let second = follow_up(&site, &nudges, "R1", "and more", "R2");
    assert_told_the_thread(&second, "and more");
    assert!(kinds(&second).contains(&"message:prompt 1".to_owned()));
    assert_eq!(second["sessionNotice"], serde_json::Value::Null);
}

/// A session the agent refuses to reopen, or that the agent exits reopening, is given up: a
/// fresh agent gets the thread so far, and the follow-up says, quietly, why the earlier
/// conversation was not reopened.
#[test]
fn a_session_that_cannot_be_reopened_falls_back_to_a_fresh_agent_and_says_why() {
    for (scenario, why) in [
        (
            "resume-refused",
            "session/resume failed: the agent refused session/resume",
        ),
        ("resume-exits", "the agent exited"),
    ] {
        let repo = TempRepo::new(&format!("resume-fails-{scenario}"));
        repo.write("a.txt", "a\n");
        let scenario = keeping(&repo, scenario);
        let (site, nudges) = run_site(&repo, &scenario);
        post_note(&site, "a.txt", 1, 1, "one");
        send(&site, &["N1"]);
        wait_for(&site, &nudges, "ended");
        drop(site);

        let (site, nudges) = run_site(&repo, &scenario);
        let second = follow_up(&site, &nudges, "R1", "and more", "R2");
        assert_eq!(second["status"], "ended", "{scenario}: {second}");
        assert_told_the_thread(&second, "and more");

        let notice = second["sessionNotice"].as_str().unwrap_or_default();
        assert!(
            notice.starts_with(
                "Sent to a new Fake with the thread so far: the earlier conversation could not \
                 be reopened ("
            ),
            "{notice}"
        );
        assert!(notice.contains(why), "{scenario}: {notice}");

        // The new session is the one kept now.
        assert_eq!(kept_session(&repo, "R1")["run"], "R2", "{scenario}");

        // The log says so: read back after a restart, the follow-up still says why.
        drop(site);

        let (site, _nudges) = run_site(&repo, &scenario);
        let read = get_json(&site, &format!("{RUN}?id=R2"));
        assert_eq!(read["sessionNotice"], notice, "{scenario}: {read}");
    }
}

/// A session is reopened only by the agent and model it ran: another model in the settings
/// starts a fresh agent, told the thread, with no notice (nothing failed).
#[test]
fn another_model_in_the_settings_starts_a_fresh_agent() {
    let repo = TempRepo::new("resume-model");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "resumable");
    let (site, nudges) = run_site(&repo, &scenario);
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");
    drop(site);

    let (site, nudges) = run_site(&repo, &scenario);
    let settings = serde_json::json!({
        "customAgents": [{ "name": "Fake", "command": fake_agent(&scenario) }],
        "enabledAgents": ["Fake"],
        "agent": { "name": "Fake", "model": "pro" },
    });
    let (status, body) = save(&site, &settings.to_string());
    assert_eq!(status, StatusCode::OK, "{body}");

    let second = follow_up(&site, &nudges, "R1", "and more", "R2");
    assert_told_the_thread(&second, "and more");
    assert_eq!(second["sessionNotice"], serde_json::Value::Null);
}

/// A follow-up asks for the effort its thread's run asked for, whatever the settings say now,
/// and a session reopened goes on at the level it ran at: its own report of the level as the
/// current one is no default to step up from again.
#[test]
fn a_follow_up_keeps_the_effort_of_its_run_through_a_restart() {
    let repo = TempRepo::new("resume-effort");
    repo.write("a.txt", "a\n");
    let scenario = format!("{} effort", keeping(&repo, "resumable"));
    let build = |site: &Site, word: &str| {
        let settings = serde_json::json!({
            "customAgents": [{ "name": "Fake", "command": fake_agent(&scenario) }],
            "enabledAgents": ["Fake"],
            "agent": { "name": "Fake" },
            "effort": { "build": word },
        });
        let (status, body) = save(site, &settings.to_string());
        assert_eq!(status, StatusCode::OK, "{body}");
    };

    let (site, nudges) = run_site(&repo, &scenario);
    build(&site, "deep");
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    let first = wait_for(&site, &nudges, "ended");
    let high = serde_json::json!({ "level": "high" });
    assert_eq!(first["effort"], high);
    assert_eq!(kept_session(&repo, "R1")["effort"], "high");
    drop(site);

    let (site, nudges) = run_site(&repo, &scenario);
    build(&site, "light");
    let second = follow_up(&site, &nudges, "R1", "and more", "R2");
    assert_eq!(second["effort"], high);
    assert!(
        kinds(&second).contains(&"message:reopened by session/resume".to_owned()),
        "{second}"
    );
    let log = repo.root.join(".git/postil/runs/R2.jsonl");
    let log = fs::read_to_string(log).unwrap();
    let header: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    assert_eq!(header["version"], 11);
    assert_eq!(header["effort"], serde_json::json!({ "auto": "deep" }));
}

/// An agent that exits as its effort is set is started again without it, and the run ends as
/// any does, saying why it ran at the model's default.
#[test]
fn a_run_whose_agent_exits_over_its_effort_runs_at_the_default() {
    let repo = TempRepo::new("effort-exits");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "plain effort-exits");
    let mut settings = get_json(&site, SETTINGS)["settings"].clone();
    settings["effort"]["build"] = "deep".into();
    let (status, body) = save(&site, &settings.to_string());
    assert_eq!(status, StatusCode::OK, "{body}");
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);

    let run = wait_for(&site, &nudges, "ended");
    assert_eq!(run["effort"]["level"], "medium", "{run}");
    let notice = run["effort"]["notice"].as_str().unwrap();
    assert!(
        notice.starts_with("Setting the effort to high failed (the agent exited"),
        "{notice}"
    );
    assert!(
        notice.ends_with("so it ran at its default, medium"),
        "{notice}"
    );
    let log = fs::read_to_string(repo.root.join(".git/postil/runs/R1.jsonl")).unwrap();
    assert!(
        log.lines()
            .next()
            .unwrap()
            .contains(r#""effort":{"auto":"deep"}"#),
        "{log}"
    );
}

/// A reviewer's session is never kept, even one of the author's very agent: after a review of
/// R1, which ran beside the parked author, and a restart, a follow-up of R1 reopens the
/// author's session, not the reviewer's, and is told the review ran since the author's last
/// turn; a later reopen, past that turn, is not.
#[test]
fn a_reviewer_s_session_is_never_kept_and_a_follow_up_reopens_the_author_s() {
    let repo = TempRepo::new("resume-review");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "resumable");
    let (site, nudges) = run_site(&repo, &scenario);
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");

    let author = kept_session(&repo, "R1");
    let settings = serde_json::json!({
        "customAgents": [{ "name": "Fake", "command": fake_agent(&scenario) }],
        "enabledAgents": ["Fake"],
        "agent": { "name": "Fake" },
        "reviewers": [{ "name": "Fake" }],
    });
    assert_eq!(save(&site, &settings.to_string()).0, StatusCode::OK);

    let body = serde_json::json!({ "of": "R1" }).to_string();
    assert_eq!(
        post(&site, &format!("{RUN}/review"), &body).0,
        StatusCode::OK
    );
    wait_for_run(&site, &nudges, "R2");
    assert_eq!(
        kept_session(&repo, "R1"),
        author,
        "the reviewer's is not kept"
    );

    // Past a restart the parked author is gone: the follow-up reopens its session, told the
    // review ran since.
    drop(site);

    let (site, nudges) = run_site(&repo, &scenario);
    let next = follow_up(&site, &nudges, "R1", "and more", "R3");
    assert_eq!(
        kinds(&next)[1..4],
        [
            "message:reopened by session/resume".to_owned(),
            format!(
                "message:got and more\n\n{}\n\n{}",
                crate::run::REVIEWED_SINCE,
                crate::report::ASK_AGAIN
            ),
            "message:prompt 2".to_owned()
        ],
        "{next}"
    );
    assert_eq!(kept_session(&repo, "R1")["run"], "R3");

    // The review is older than the session's last turn now: the next reopen is not told it.
    drop(site);

    let (site, nudges) = run_site(&repo, &scenario);
    let last = follow_up(&site, &nudges, "R3", "once more", "R4");
    assert_eq!(kinds(&last)[2], reminded("once more"), "{last}");
}

/// A thread that only reads keeps its ask's session: after a restart, the follow-up of the ask
/// goes on in it, read-only as the ask was.
#[test]
fn an_ask_s_follow_up_reopens_its_session_after_a_restart() {
    let repo = TempRepo::new("resume-ask");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "resumable");
    let (site, nudges) = run_site(&repo, &scenario);
    let ask = serde_json::json!({
        "note": {
            "path": "a.txt",
            "lines": { "start": 1, "end": 1 },
            "snippet": "a",
            "body": "Why?",
        },
    });
    let (status, reply) = post(&site, &format!("{RUN}/ask"), &ask.to_string());
    assert_eq!(status, StatusCode::OK, "{reply}");
    wait_for_run(&site, &nudges, "R1");
    assert_eq!(kept_session(&repo, "R1")["run"], "R1");
    drop(site);

    let (site, nudges) = run_site(&repo, &scenario);
    let second = follow_up(&site, &nudges, "R1", "And then?", "R2");
    assert_eq!(second["readOnly"], true, "{second}");
    assert_eq!(
        kinds(&second)[1..3],
        [
            "message:reopened by session/resume".to_owned(),
            "message:got And then?".to_owned(),
        ],
        "{second}"
    );
}

/// A memory draft runs on an agent of its own while the author is parked beside it, and never
/// in the author's session: with the author still there, a follow-up of the author's run goes
/// on in it, and the thread's session runs the follow-up; once the author is gone (here with
/// the window), a follow-up reopens the author's session as the author left it, the draft's
/// turn not in it.
#[test]
fn a_memory_draft_leaves_the_author_s_session_as_the_author_left_it() {
    let repo = TempRepo::new("resume-draft");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "resumable");
    let (site, nudges) = run_site(&repo, &scenario);
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");

    let session = kept_session(&repo, "R1");
    let draft = |note: &str, id: &str, of: &str| {
        let body = serde_json::json!({ "note": note }).to_string();
        let (status, reply) = post(&site, "postil://localhost/api/memory/draft", &body);
        assert_eq!(status, StatusCode::OK, "{reply}");

        let draft = super::memory::run_ended(&site, &nudges, id);
        assert_eq!(
            draft["remember"],
            serde_json::json!({ "of": of }),
            "{draft}"
        );
    };
    draft("N1", "R2", "R1");
    assert_eq!(
        kept_session(&repo, "R1"),
        session,
        "the draft kept no session"
    );

    // The parked author goes on with a follow-up of its run.
    let hot = follow_up(&site, &nudges, "R1", "and more", "R3");
    assert_eq!(
        kinds(&hot)[1..3],
        [reminded("and more"), "message:prompt 2".to_owned()],
        "{hot}"
    );
    assert_eq!(kept_session(&repo, "R1")["id"], session["id"]);
    assert_eq!(kept_session(&repo, "R1")["run"], "R3");

    // Another draft parks the author again; then the window goes, and with it the author.
    draft("N1", "R4", "R3");
    drop(site);

    let (site, nudges) = run_site(&repo, &scenario);
    let reopened = follow_up(&site, &nudges, "R3", "once more", "R5");
    assert_eq!(
        kinds(&reopened)[1..4],
        [
            "message:reopened by session/resume".to_owned(),
            reminded("once more"),
            "message:prompt 3".to_owned()
        ],
        "the author's two turns, and no draft's: {reopened}"
    );
}

/// A session opened under another sandbox than a follow-up's agent would get is never
/// reopened: the follow-up starts a fresh agent, told the thread, with no notice.
#[test]
fn a_session_opened_under_another_sandbox_is_not_reopened() {
    let repo = TempRepo::new("resume-sandbox");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "resumable");
    let (site, nudges) = run_site(&repo, &scenario);
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");
    drop(site);

    // As a session of an untrusted checkout's agent would say.
    let file = repo.root.join(".git/postil/threads.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let sandboxed = &mut record["threads"][0]["session"]["sandboxed"];
    assert_eq!(*sandboxed, false);
    *sandboxed = true.into();
    fs::write(&file, serde_json::to_vec(&record).unwrap()).unwrap();

    let (site, nudges) = run_site(&repo, &scenario);
    let second = follow_up(&site, &nudges, "R1", "and more", "R2");
    assert_told_the_thread(&second, "and more");
    assert_eq!(second["sessionNotice"], serde_json::Value::Null, "{second}");
    assert_eq!(kept_session(&repo, "R1")["sandboxed"], false);
}

/// Postil commits nothing in an untrusted thread's worktree that has another branch checked out
/// than the thread's: the run says so, naming the branch, which stays where it was.
#[test]
fn an_untrusted_thread_s_work_is_committed_only_on_its_own_branch() {
    let repo = TempRepo::new("untrusted-branch");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "writes");
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");
    drop(site);

    let file = repo.root.join(".git/postil/threads.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record["threads"][0]["untrusted"] = true.into();
    fs::write(&file, serde_json::to_vec(&record).unwrap()).unwrap();

    git_out(&repo.root, &["branch", "other"]);
    let worktree = PathBuf::from(record["threads"][0]["path"].as_str().unwrap());
    git_out(&worktree, &["symbolic-ref", "HEAD", "refs/heads/other"]);
    fs::write(worktree.join("b.txt"), "b\n").unwrap();
    let before = git_out(&repo.root, &["rev-parse", "other"]);

    let (site, nudges) = run_site(&repo, "writes");
    let run = follow_up(&site, &nudges, "R1", "and more", "R2");
    assert!(run.to_string().contains("it is on branch other"), "{run}");
    assert_eq!(git_out(&repo.root, &["rev-parse", "other"]), before);
}

/// An author that exits while a memory draft runs beside it, parked or let go first, leaves
/// the thread's session as it was: the draft's agent keeps none, and a follow-up of the
/// author's run reopens the author's session in a new process.
#[test]
fn an_author_that_exits_beside_a_memory_draft_leaves_its_session_to_reopen() {
    let repo = TempRepo::new("resume-draft-exits");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "resumable-exits");
    let (site, nudges) = run_site(&repo, &scenario);
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");

    let session = kept_session(&repo, "R1");
    assert_eq!(session["run"], "R1");

    let body = serde_json::json!({ "note": "N1" }).to_string();
    let (status, reply) = post(&site, "postil://localhost/api/memory/draft", &body);
    assert_eq!(status, StatusCode::OK, "{reply}");
    super::memory::run_ended(&site, &nudges, "R2");
    assert_eq!(kept_session(&repo, "R1"), session, "{session}");

    let next = follow_up(&site, &nudges, "R1", "and more", "R3");
    assert_eq!(
        kinds(&next)[1..4],
        [
            "message:reopened by session/resume".to_owned(),
            reminded("and more"),
            "message:prompt 2".to_owned()
        ],
        "{next}"
    );
    assert_eq!(kept_session(&repo, "R1")["id"], session["id"]);
    assert_eq!(kept_session(&repo, "R1")["run"], "R3");
}

/// A kept author that goes after a follow-up chose it, before the launch reaches it (here let
/// go by the window), is replaced by a new process that reopens its session: the follow-up
/// goes on in the same conversation rather than failing. The session is on record as running
/// the follow-up before its prompt goes, so a restart while it runs leaves it to reopen.
#[test]
fn a_kept_author_that_goes_before_the_follow_up_reaches_it_has_its_session_reopened() {
    let repo = TempRepo::new("resume-kept-goes");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "resumable");
    let (site, nudges) = run_site(&repo, &scenario);
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");

    let session = kept_session(&repo, "R1");
    let runner = site.runner().unwrap();
    let (release, held) = runner.hold_kept_launch();
    std::thread::scope(|scope| {
        let posted = scope.spawn(|| {
            let body = serde_json::json!({ "of": "R1", "text": "and more" }).to_string();
            post(&site, &format!("{RUN}/follow"), &body)
        });

        held.recv_timeout(WAIT).expect("the launch got to the gate");
        assert_eq!(
            kept_session(&repo, "R1")["run"],
            "R2",
            "on record before the prompt goes"
        );
        runner.let_thread_agents_go("R1");
        drop(release);

        let (status, body) = posted.join().unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
    });

    let next = wait_for_run(&site, &nudges, "R2");
    assert_eq!(
        kinds(&next)[1..4],
        [
            "message:reopened by session/resume".to_owned(),
            reminded("and more"),
            "message:prompt 2".to_owned()
        ],
        "{next}"
    );
    assert_eq!(kept_session(&repo, "R1")["id"], session["id"]);
    assert_eq!(kept_session(&repo, "R1")["run"], "R2");
}

/// A review another window ran of the thread since its kept author's last turn is told to
/// the author with the follow-up, as one run beside it is: read from the run logs, which
/// every window shares.
#[test]
fn a_kept_author_is_told_of_a_review_another_window_ran() {
    let repo = TempRepo::new("resume-kept-reviewed");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "resumable");
    let (site, nudges) = run_site(&repo, &scenario);
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");

    // Another window's review of R1: its log's header names the run it reviews.
    let runs = repo.root.join(".git/postil/runs");
    let first = fs::read_to_string(runs.join("R1.jsonl")).unwrap();
    let mut header: serde_json::Value =
        serde_json::from_str(first.lines().next().unwrap()).unwrap();
    header["id"] = "R2".into();
    header["review"] = serde_json::json!({ "of": "R1", "reviewer": 1, "reviewers": 1 });
    fs::write(runs.join("R2.jsonl"), format!("{header}\n")).unwrap();

    let next = follow_up(&site, &nudges, "R1", "and more", "R3");
    assert_eq!(
        kinds(&next)[1..3],
        [
            format!(
                "message:got and more\n\n{}\n\n{}",
                crate::run::REVIEWED_SINCE,
                crate::report::ASK_AGAIN
            ),
            "message:prompt 2".to_owned()
        ],
        "{next}"
    );
}

/// A reopen that fails for a reason not the session's (here the new session the agent is
/// asked for once it refused the old one) fails the follow-up, as a start that fails does:
/// no second process is tried, and the thread keeps the session it had.
#[test]
fn a_reopen_that_fails_for_another_reason_than_the_session_fails_the_follow_up() {
    let repo = TempRepo::new("resume-new-fails");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "resume-refused-new-fails");
    let (site, nudges) = run_site(&repo, &scenario);
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");

    let session = kept_session(&repo, "R1");
    drop(site);

    let (site, nudges) = run_site(&repo, &scenario);
    let second = follow_up(&site, &nudges, "R1", "and more", "R2");
    assert_eq!(second["status"], "failed", "{second}");

    let failed = second["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "failed")
        .unwrap()["error"]
        .clone();
    assert!(
        failed
            .as_str()
            .is_some_and(|error| error.contains("no new session after a refused reopen")),
        "{second}"
    );
    assert_eq!(second["sessionNotice"], serde_json::Value::Null, "{second}");
    assert_eq!(kept_session(&repo, "R1"), session);
}

/// A kept agent that offers no way to reopen its session, and goes after a follow-up chose
/// it, before the launch reaches it, fails the follow-up: its prompt was written for that
/// agent, and a fresh one given it would start from a bare line.
#[test]
fn a_kept_agent_that_goes_before_the_follow_up_reaches_it_and_cannot_be_reopened_fails_it() {
    let repo = TempRepo::new("resume-kept-goes-plain");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "plain");
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");

    let runner = site.runner().unwrap();
    let (release, held) = runner.hold_kept_launch();
    std::thread::scope(|scope| {
        let posted = scope.spawn(|| {
            let body = serde_json::json!({ "of": "R1", "text": "and more" }).to_string();
            post(&site, &format!("{RUN}/follow"), &body)
        });

        held.recv_timeout(WAIT).expect("the launch got to the gate");
        runner.let_thread_agents_go("R1");
        drop(release);

        let (status, body) = posted.join().unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("send it again"), "{body}");
    });

    let failed = get_json(&site, &format!("{RUN}?id=R2"));
    assert_eq!(failed["status"], "failed", "{failed}");
}
