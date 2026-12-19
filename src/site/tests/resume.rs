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

/// A reviewer's session is never kept, even one of the author's very agent: after a review of
/// R1, whose reviewer took the author's place in the window, a follow-up of R1 reopens the
/// author's session, not the reviewer's.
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

/// A memory draft never leaves its turn in the session a follow-up of the author's run
/// reopens. Run on the author's kept agent, the draft's turn is in that session, so the thread
/// keeps it no more and the follow-up starts fresh, told the thread; run on an agent of its
/// own, the author's session is reopened as the author left it, its count of prompts at 1.
#[test]
fn a_memory_draft_s_turn_is_never_in_a_reopened_session() {
    let repo = TempRepo::new("resume-draft");
    repo.write("a.txt", "a\n");
    let scenario = keeping(&repo, "resumable");
    let (site, nudges) = run_site(&repo, &scenario);
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    wait_for(&site, &nudges, "ended");
    let body = serde_json::json!({ "note": "N1" }).to_string();
    let (status, reply) = post(&site, "postil://localhost/api/memory/draft", &body);
    assert_eq!(status, StatusCode::OK, "{reply}");
    let draft = super::memory::run_ended(&site, &nudges, "R2");
    assert_eq!(
        draft["remember"],
        serde_json::json!({ "of": "R1" }),
        "{draft}"
    );
    drop(site);

    let (site, nudges) = run_site(&repo, &scenario);
    let third = follow_up(&site, &nudges, "R1", "and more", "R3");
    let said = kinds(&third);
    if said.contains(&"message:reopened by session/resume".to_owned()) {
        assert!(said.contains(&"message:prompt 2".to_owned()), "{said:?}");
    } else {
        assert_told_the_thread(&third, "and more");
        assert_eq!(third["sessionNotice"], serde_json::Value::Null, "{third}");
    }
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
