use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

use std::process::Command;

use super::*;
use crate::acp::wire::{
    Location, PermissionKind, PlanEntry, PlanEntryStatus, ToolCall, ToolCallContent,
    ToolCallStatus, ToolKind,
};
use crate::testing::{TempDir, make_fifo, read_fifo};

/// Long enough for Node to start on a loaded machine; a test that waits this long has
/// failed (it bounds a hang, it times nothing).
const WAIT: Duration = Duration::from_secs(20);

fn fake_agent() -> PathBuf {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake-agent.mjs");
    assert!(
        !script.to_string_lossy().contains(char::is_whitespace),
        "agent commands are split on whitespace, so the checkout path cannot hold any"
    );
    script
}

fn command(scenario: &str) -> String {
    format!("node {} {scenario}", fake_agent().display())
}

/// Starts the fake agent in `scenario`, with its events on the returned channel.
fn start(scenario: &str) -> Result<(Agent, Receiver<Event>)> {
    start_command(&command(scenario), WAIT)
}

fn start_command(command: &str, timeout: Duration) -> Result<(Agent, Receiver<Event>)> {
    let (sender, events) = mpsc::channel();
    let search_path = std::env::var_os("PATH").expect("PATH is set");
    let launch = Launch {
        command,
        cwd: Path::new(env!("CARGO_MANIFEST_DIR")),
        search_path: &search_path,
        mcp_servers: &[],
        timeout,
        sandbox: crate::sandbox::SandboxMode::None,
        branch: None,
        read_only: false,
    };

    let agent = Agent::spawn(&launch, move |event| drop(sender.send(event)))?
        .open_session(&SessionAsk::default())?
        .agent;

    Ok((agent, events))
}

/// Postil's own panic while it reads an agent ends that agent, and its exit says why: whoever
/// waits for it goes on.
#[test]
fn an_adapter_postil_keeps_starts_from_its_own_copy_in_place_of_npx() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = TempDir::new("acp-kept-adapter");
    let program = |path: PathBuf| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();

        path
    };
    let npx = program(dir.path().join("bin/npx"));
    let adapters = dir.path().join("adapters");
    let kept =
        program(adapters.join("claude-agent-acp/0.120.1/node_modules/.bin/claude-agent-acp"));
    fs::write(adapters.join("claude-agent-acp/current"), "0.120.1").unwrap();
    let search_path = std::env::join_paths([dir.path().join("bin")]).unwrap();
    let started = |command: &str, adapters: Option<&Path>| {
        let launch = Launch {
            command,
            cwd: dir.path(),
            search_path: &search_path,
            mcp_servers: &[],
            timeout: WAIT,
            sandbox: crate::sandbox::SandboxMode::None,
            branch: None,
            read_only: false,
        };
        let mut words = command.split_whitespace();
        let program = words.next().unwrap();
        let (path, words) = started_by(&launch, program, words.collect(), adapters).unwrap();

        (path, words.join(" "))
    };

    // The catalog's command: the copy, and none of `npx`'s words.
    let claude = "npx -y @agentclientprotocol/claude-agent-acp";
    assert_eq!(started(claude, Some(&adapters)), (kept, String::new()));

    // With no copy kept, one not installed yet, or a command of the engineer's own: `npx`,
    // with its words.
    let codex = "npx -y @zed-industries/codex-acp";
    let own = "npx -y @agentclientprotocol/claude-agent-acp --beta";
    for (command, adapters) in [
        (claude, None),
        (codex, Some(adapters.as_path())),
        (own, Some(adapters.as_path())),
    ] {
        let words = command.strip_prefix("npx ").unwrap().to_owned();
        assert_eq!(
            started(command, adapters),
            (npx.clone(), words),
            "{command}"
        );
    }
}

#[test]
fn a_panic_while_reading_an_agent_ends_it_and_is_told_as_its_exit() {
    let (sender, events) = mpsc::channel();
    let search_path = std::env::var_os("PATH").expect("PATH is set");
    let command = command("text");
    let launch = Launch {
        command: &command,
        cwd: Path::new(env!("CARGO_MANIFEST_DIR")),
        search_path: &search_path,
        mcp_servers: &[],
        timeout: WAIT,
        sandbox: crate::sandbox::SandboxMode::None,
        branch: None,
        read_only: false,
    };
    let agent = Agent::spawn(&launch, move |event| match event {
        Event::Exited { stderr } => sender.send(stderr).unwrap(),
        _ => panic!("an event's panic"),
    })
    .unwrap()
    .open_session(&SessionAsk::default())
    .unwrap()
    .agent;

    agent.prompt(&[text("one")]).unwrap();
    let stderr = events.recv_timeout(WAIT).expect("its exit is told");
    assert!(stderr.contains("an event's panic"), "{stderr}");
    assert!(!agent.is_alive());
}

/// A fresh file for the fake agent's sessions, in `dir`.
fn sessions_file(dir: &TempDir) -> PathBuf {
    dir.path().join("sessions.json")
}

/// A session set to the model "pro".
fn on_pro() -> SessionAsk<'static> {
    SessionAsk {
        model: Some("pro"),
        ..SessionAsk::default()
    }
}

/// Starts the fake agent from `command` and opens a session, reopening `session` when given.
fn open(command: &str, session: Option<&str>) -> Result<(Opened, Receiver<Event>)> {
    open_asking(command, session, &on_pro())
}

/// As [`open`], the session set to what `ask` says.
fn open_asking(
    command: &str,
    session: Option<&str>,
    ask: &SessionAsk<'_>,
) -> Result<(Opened, Receiver<Event>)> {
    open_in(
        command,
        session,
        ask,
        crate::sandbox::SandboxMode::None,
        &[],
    )
}

/// As [`open_asking`], the agent started in `sandbox` and its session given `mcp_servers`.
fn open_in(
    command: &str,
    session: Option<&str>,
    ask: &SessionAsk<'_>,
    sandbox: crate::sandbox::SandboxMode,
    mcp_servers: &[McpServer],
) -> Result<(Opened, Receiver<Event>)> {
    let (sender, events) = mpsc::channel();
    let search_path = std::env::var_os("PATH").expect("PATH is set");
    let launch = Launch {
        command,
        cwd: Path::new(env!("CARGO_MANIFEST_DIR")),
        search_path: &search_path,
        mcp_servers,
        timeout: WAIT,
        sandbox,
        branch: None,
        read_only: false,
    };

    let starting = Agent::spawn(&launch, move |event| drop(sender.send(event)))?;
    let opened = match session {
        Some(session) => starting.reopen_session(session, ask)?,
        None => starting.open_session(ask)?,
    };

    Ok((opened, events))
}

/// Sends `words` and returns everything the agent said in the turn, in order.
fn turn(agent: &Agent, events: &Receiver<Event>, words: &str) -> Vec<String> {
    agent.prompt(&[text(words)]).unwrap();
    let mut told = Vec::new();
    loop {
        match next(events) {
            Event::Update(SessionUpdate::AgentMessageChunk {
                content: ContentBlock::Text { text },
                ..
            }) => told.push(text),
            Event::TurnEnded(_) => return told,
            _ => {}
        }
    }
}

/// Claude Code's own sandbox cannot start inside Postil's, so every session Claude opens or
/// reopens there has it off. No other session is told anything of it.
#[test]
fn claude_s_own_sandbox_is_off_only_inside_postil_s() {
    use crate::sandbox::SandboxMode;

    let dir = TempDir::new("acp-inner-sandbox");
    let off = serde_json::json!({
        "claudeCode": { "options": { "settings": { "sandbox": { "enabled": false } } } }
    });
    // The fake agent is told for Claude by a word of its command, here its sessions file.
    for (agent, mode, meta) in [
        ("claude", SandboxMode::None, None),
        ("claude", SandboxMode::UntrustedWorktree, Some(&off)),
        ("claude", SandboxMode::ReadOnly, Some(&off)),
        ("other", SandboxMode::ReadOnly, None),
    ] {
        let store = dir.path().join(format!("{agent}-{mode:?}.json"));
        let command = format!("{} {}", command("resumable-exits"), store.display());
        let mut session: Option<String> = None;
        for how in ["new", "reopened"] {
            let (opened, events) =
                open_in(&command, session.as_deref(), &on_pro(), mode, &[]).unwrap();
            let told = turn(&opened.agent, &events, how);
            let sessions = told
                .iter()
                .find_map(|text| text.strip_prefix("sessions "))
                .unwrap();
            let sessions: Vec<Value> = serde_json::from_str(sessions).unwrap();

            assert_eq!(sessions.len(), 1, "{agent} {mode:?} {how}");
            assert_eq!(sessions[0].get("_meta"), meta, "{agent} {mode:?} {how}");
            session = Some(opened.agent.session.clone());
        }
    }
}

/// A session asked for again without its MCP servers is told so too.
#[test]
fn claude_s_own_sandbox_stays_off_when_its_servers_are_refused() {
    let dir = TempDir::new("acp-inner-sandbox-servers");
    let store = dir.path().join("claude.json");
    let command = format!(
        "{} {}",
        command("resumable-refuses-servers"),
        store.display()
    );
    let server = McpServer {
        name: "memory".to_owned(),
        command: "/bin/memory".to_owned(),
        args: Vec::new(),
        env: Vec::new(),
    };
    let sandbox = crate::sandbox::SandboxMode::ReadOnly;
    let (opened, events) = open_in(&command, None, &on_pro(), sandbox, &[server]).unwrap();
    assert!(opened.servers_refused.is_some());

    let told = turn(&opened.agent, &events, "one");
    let sessions = told
        .iter()
        .find_map(|text| text.strip_prefix("sessions "))
        .unwrap();
    let sessions: Vec<Value> = serde_json::from_str(sessions).unwrap();
    assert_eq!(sessions.len(), 2);
    for session in sessions {
        assert_eq!(session["_meta"], wire::claude_unsandboxed());
    }
}

/// The effort is set after the model, to a level that model offers; one that cannot be set
/// leaves the session at its default, says why, and fails nothing.
#[test]
fn the_effort_is_set_for_the_model_in_effect_and_never_fails_the_start() {
    use EffortWord::{Deep, Light, Normal};

    let auto = EffortChoice::Auto;
    let level = |level: &str| EffortChoice::Level(level.to_owned());
    let not_offered = "This model no longer offers high, so it ran at its default, low";
    let refused = "Setting the effort to high failed (the agent refused \
                   session/set_config_option: no option effort=high (-32602)), so it ran at its default, medium";
    let none = "This model has no effort setting, so it ran without high";
    for (scenario, model, effort, set, ran, notice) in [
        ("effort", "m", auto(Normal), "not set", Some("medium"), None),
        ("effort", "m", auto(Light), "low", Some("low"), None),
        ("effort", "m", auto(Deep), "high", Some("high"), None),
        ("effort", "m", level("max"), "max", Some("max"), None),
        // Only "pro" offers it: the levels were read once the model was set.
        (
            "effort",
            "pro",
            auto(Light),
            "minimal",
            Some("minimal"),
            None,
        ),
        ("effort", "pro", auto(Deep), "not set", Some("low"), None),
        (
            "effort",
            "pro",
            level("high"),
            "not set",
            Some("low"),
            Some(not_offered),
        ),
        ("effort", "fast", auto(Deep), "not set", None, None),
        ("effort", "fast", level("high"), "not set", None, Some(none)),
        (
            "effort-refused",
            "m",
            auto(Deep),
            "not set",
            Some("medium"),
            Some(refused),
        ),
    ] {
        let ask = SessionAsk {
            model: Some(model),
            effort,
            ran_at: None,
        };
        let command = format!("node {} plain {scenario}", fake_agent().display());
        let (opened, events) = open_asking(&command, None, &ask).unwrap();
        let expected = EffortRan {
            level: ran.map(str::to_owned),
            notice: notice.map(str::to_owned),
        };
        assert_eq!(*opened.agent.effort(), expected, "{ask:?}");

        let said = turn(&opened.agent, &events, "go");
        assert_eq!(said[1], format!("effort {set}"), "{ask:?}");
    }
}

/// An agent that exits, or never answers, as its effort is set fails with an error of its own,
/// for the caller to start another that is asked for none.
#[test]
fn an_agent_lost_as_its_effort_is_set_says_so() {
    let deep = SessionAsk {
        model: None,
        effort: EffortChoice::Auto(EffortWord::Deep),
        ran_at: None,
    };
    for (scenario, why) in [
        ("effort-exits", "exited"),
        ("effort-silent", "did not answer"),
    ] {
        let command = format!("node {} plain {scenario}", fake_agent().display());
        let error = open_asking(&command, None, &deep).unwrap_err();
        assert!(matches!(error, Error::EffortNotSet { .. }), "{error}");

        let said = error.to_string();
        assert!(
            said.starts_with("Setting the effort to high failed ("),
            "{said}"
        );
        assert!(said.contains(why), "{said}");
    }
}

/// A session a process of the agent opened is reopened by a new one, with `session/resume`
/// when the agent offers it, else with `session/load`, whose replay, before and after its reply,
/// is never passed on as the next turn's. The model is set again when the reopened session is
/// on another.
#[test]
fn a_session_is_reopened_by_a_new_process_with_resume_else_load() {
    for (scenario, method) in [
        ("resumable", Reopened::Resumed),
        ("loadable", Reopened::Loaded),
    ] {
        let dir = TempDir::new(&format!("acp-reopen-{scenario}"));
        let command = format!(
            "node {} {scenario} {}",
            fake_agent().display(),
            sessions_file(&dir).display()
        );
        let (first, events) = open(&command, None).unwrap();
        assert_eq!(first.reopened, Reopened::New);
        let session = first.agent.session_id().to_owned();
        turn(&first.agent, &events, "one");
        drop(first);

        let (again, events) = open(&command, Some(&session)).unwrap();
        assert_eq!(again.reopened, method, "{scenario}");
        assert_eq!(again.agent.session_id(), session);
        assert_eq!(again.agent.model(), Some("pro"));
        let name = if method == Reopened::Resumed {
            "session/resume"
        } else {
            "session/load"
        };
        assert_eq!(
            turn(&again.agent, &events, "two"),
            [
                format!("reopened by {name}"),
                "model pro".to_owned(),
                "got two".to_owned(),
                "prompt 2".to_owned()
            ],
            "{scenario}: the session's count goes on, and nothing replayed shows"
        );
    }
}

/// A reopen answered with a `null` result, which the schema allows, reopens the session: it
/// reports no settings, so the model asked for is the one taken to be on.
#[test]
fn a_reopen_answered_with_no_result_reopens_the_session() {
    let dir = TempDir::new("acp-reopen-null");
    let command = format!(
        "node {} resumable-null {}",
        fake_agent().display(),
        sessions_file(&dir).display()
    );

    let (first, events) = open(&command, None).unwrap();
    let session = first.agent.session_id().to_owned();
    turn(&first.agent, &events, "one");
    drop(first);

    let (again, events) = open(&command, Some(&session)).unwrap();
    assert_eq!(again.reopened, Reopened::Resumed);
    assert_eq!(again.agent.model(), Some("pro"));

    let told = turn(&again.agent, &events, "two");
    assert_eq!(
        told.last().map(String::as_str),
        Some("prompt 2"),
        "{told:?}"
    );
}

/// A session that cannot be reopened (the agent offers no way to, or refuses the one asked
/// for, or does not know the session) is replaced by a new one in the same process, which says
/// why; an agent that exits as it reopens one fails the open.
#[test]
fn a_session_that_cannot_be_reopened_is_replaced_by_a_new_one_that_says_why() {
    let dir = TempDir::new("acp-not-reopened");
    let store = sessions_file(&dir);
    let with = |scenario: &str| {
        format!(
            "node {} {scenario} {}",
            fake_agent().display(),
            store.display()
        )
    };
    let refused = |opened: &Opened| match &opened.reopened {
        Reopened::Refused(why) => why.clone(),
        other => panic!("{other:?}"),
    };

    let (opened, events) = open(&with("ok"), Some("S-gone")).unwrap();
    assert_eq!(
        refused(&opened),
        "the agent offers neither session/resume nor session/load"
    );
    assert_eq!(turn(&opened.agent, &events, "one")[2], "prompt 1");

    let (opened, _events) = open(&with("resume-refused"), Some("S-gone")).unwrap();
    let why = refused(&opened);
    assert!(why.starts_with("session/resume failed: "), "{why}");
    assert!(why.contains("Resource not found: S-gone"), "{why}");
    assert_ne!(opened.agent.session_id(), "S-gone");

    let (opened, _events) = open(&with("resumable"), Some("S-unknown")).unwrap();
    assert!(refused(&opened).contains("Resource not found"));

    let error = open(&with("resume-exits"), Some("S-gone")).unwrap_err();
    assert!(matches!(error, Error::AgentExited { .. }), "{error:?}");
}

fn next(events: &Receiver<Event>) -> Event {
    events
        .recv_timeout(WAIT)
        .expect("the agent sends another event")
}

/// The text of the next event, which must be a message chunk.
fn said(events: &Receiver<Event>) -> String {
    match next(events) {
        Event::Update(SessionUpdate::AgentMessageChunk {
            content: ContentBlock::Text { text },
            ..
        }) => text,
        other => panic!("expected a message, got {other:?}"),
    }
}

/// A path in the checkout, the fake agent's working directory, as agents report paths.
fn in_checkout(path: &str) -> String {
    format!("{}/{path}", env!("CARGO_MANIFEST_DIR"))
}

fn text(text: &str) -> ContentBlock {
    ContentBlock::Text {
        text: text.to_owned(),
    }
}

fn assert_turn_usage(events: &Receiver<Event>) {
    assert!(matches!(
        next(events),
        Event::Update(SessionUpdate::UsageUpdate {
            used: Some(10),
            size: Some(100),
            cost: Some(_),
        })
    ));
}

fn assert_turn_ended_with_usage(events: &Receiver<Event>) {
    let Event::TurnEnded(TurnEnd::Stopped {
        reason: StopReason::EndTurn,
        usage: Some(usage),
        cost: None,
    }) = next(events)
    else {
        panic!("expected end_turn with usage");
    };
    assert_eq!(
        (usage.input_tokens, usage.output_tokens, usage.total_tokens),
        (Some(120), Some(30), Some(160))
    );
}

#[test]
fn a_turn_delivers_every_update_in_order_and_ends_with_the_stop_reason() {
    let (agent, events) = start("turn").unwrap();
    assert_eq!(agent.model(), Some("m"));

    let link = ContentBlock::ResourceLink {
        uri: "file:///repo/src/a.rs".to_owned(),
        name: "src/a.rs".to_owned(),
    };
    agent.prompt(&[text("fix N1"), link]).unwrap();

    assert_eq!(said(&events), "got fix N1 | file:///repo/src/a.rs");
    assert_eq!(said(&events), "prompt 1");
    assert_turn_usage(&events);
    assert_eq!(said(&events), "fs answered -32601");
    assert_eq!(
        next(&events),
        Event::Update(SessionUpdate::AgentThoughtChunk {
            content: text("hmm")
        })
    );
    assert_eq!(
        next(&events),
        Event::Update(SessionUpdate::ToolCall(ToolCall {
            tool_call_id: "t1".to_owned(),
            title: "Edit src/a.rs".to_owned(),
            kind: ToolKind::Edit,
            status: ToolCallStatus::Pending,
            content: Vec::new(),
            locations: vec![Location {
                path: in_checkout("src/a.rs"),
                line: Some(3)
            }],
            raw_input: None,
            raw_output: None,
        }))
    );

    // A kind newer than the pinned schema reads as Other instead of losing the call.
    let Event::Update(SessionUpdate::ToolCall(call)) = next(&events) else {
        panic!("expected the second tool call");
    };
    assert_eq!(
        (call.tool_call_id.as_str(), call.kind),
        ("t2", ToolKind::Other)
    );

    let Event::Permission(request) = next(&events) else {
        panic!("expected a permission request");
    };
    assert_eq!(request.tool_call.tool_call_id, "t1");
    let kinds: Vec<_> = request.options.iter().map(|option| option.kind).collect();
    assert_eq!(
        kinds,
        [
            PermissionKind::AllowOnce,
            PermissionKind::AllowAlways,
            PermissionKind::RejectOnce
        ]
    );

    agent.answer_permission(request.number, "always").unwrap();
    assert_eq!(said(&events), "chose always");
    assert!(
        matches!(
            agent.answer_permission(request.number, "once"),
            Err(Error::NoSuchRequest)
        ),
        "a request is answered once"
    );

    let Event::Update(SessionUpdate::ToolCallUpdate(done)) = next(&events) else {
        panic!("expected the tool call's update");
    };
    assert_eq!(done.status, Some(ToolCallStatus::Completed));
    assert_eq!(
        done.content,
        Some(vec![ToolCallContent::Diff {
            path: in_checkout("src/a.rs"),
            old_text: Some("a".to_owned()),
            new_text: "b".to_owned(),
        }])
    );
    assert_eq!(done.title, None, "fields the update leaves out stay unset");
    assert_eq!(
        next(&events),
        Event::Update(SessionUpdate::Plan {
            entries: vec![PlanEntry {
                content: "Fix N1".to_owned(),
                status: PlanEntryStatus::Completed,
            }]
        })
    );
    assert_turn_ended_with_usage(&events);

    // The session stays open for the next prompt.
    agent.prompt(&[text("again")]).unwrap();
    assert_eq!(said(&events), "got again");
    assert_eq!(
        said(&events),
        "prompt 2",
        "the same process, so the same session"
    );
}

/// What `initialize` advertised is kept on the agent. A capability worded in a way the schema
/// does not allow, or left out, is one the agent does not have, and the session opens all the
/// same.
#[test]
fn the_session_capabilities_an_agent_advertises_are_kept_and_odd_ones_read_as_absent() {
    let advertised = |scenario: &str| {
        let (agent, _events) = start(scenario).expect("the session opens");
        agent.session_capabilities()
    };

    let none = SessionCapabilities::default();
    let dir = TempDir::new("acp-advertised");

    assert_eq!(
        advertised("session-capabilities"),
        SessionCapabilities {
            load: true,
            resume: true,
            list: true,
            close: true,
            delete: false,
        }
    );
    assert_eq!(
        advertised(&format!("loadable {}", sessions_file(&dir).display())),
        SessionCapabilities { load: true, ..none }
    );

    // The default scenario advertises none, so the run tests keep no session.
    assert_eq!(advertised("ok"), none);
    assert_eq!(advertised("no-capabilities"), none);
    assert_eq!(advertised("malformed-capabilities"), none);
    assert_eq!(advertised("capabilities-not-an-object"), none);
}

#[test]
fn a_cancel_after_the_turn_ended_leaves_the_next_turn_s_requests_alone() {
    let (agent, events) = start("turn").unwrap();
    agent.prompt(&[text("x")]).unwrap();

    loop {
        match next(&events) {
            Event::Permission(request) => {
                agent.answer_permission(request.number, "once").unwrap();
            }
            Event::TurnEnded(_) => break,
            _ => {}
        }
    }

    assert_eq!(agent.cancel().unwrap(), Vec::<usize>::new());

    agent.prompt(&[text("y")]).unwrap();
    let request = loop {
        if let Event::Permission(request) = next(&events) {
            break request;
        }
    };
    assert_eq!(request.number, 1, "numbers count on across turns");
    agent.answer_permission(request.number, "once").unwrap();
}

#[test]
fn an_answer_the_agent_did_not_offer_is_refused_and_the_request_stays_open() {
    let (agent, events) = start("turn").unwrap();
    agent.prompt(&[text("x")]).unwrap();

    let request = loop {
        if let Event::Permission(request) = next(&events) {
            break request;
        }
    };

    assert!(matches!(
        agent.answer_permission(request.number, "yes please"),
        Err(Error::BadRequest(_))
    ));
    agent.answer_permission(request.number, "no").unwrap();
    assert_eq!(said(&events), "chose no");
}

#[test]
fn cancel_answers_open_requests_cancelled_and_the_turn_ends_cancelled() {
    let (agent, events) = start("cancel").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    assert_eq!(said(&events), "got x");
    said(&events);
    let Event::Question(question) = next(&events) else {
        panic!("expected a question");
    };

    assert!(
        matches!(agent.prompt(&[text("y")]), Err(Error::TurnRunning)),
        "one turn at a time"
    );
    assert_eq!(agent.cancel().unwrap(), [question.number]);
    assert_eq!(said(&events), "question cancel");

    // Asked while the cancel is under way: answered at once, and never an event.
    assert_eq!(said(&events), "late permission cancelled");
    assert_eq!(said(&events), "late question cancel");
    assert_eq!(
        next(&events),
        Event::TurnEnded(TurnEnd::Stopped {
            reason: StopReason::Cancelled,
            usage: None,
            cost: None,
        })
    );
    assert!(matches!(
        agent.answer_question(question.number, &ElicitationReply::Decline),
        Err(Error::NoSuchRequest)
    ));
}

#[test]
fn unreadable_messages_are_reported_and_the_turn_goes_on() {
    let (agent, events) = start("garbage").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    assert_eq!(said(&events), "got x");
    said(&events);

    for expected in [
        "a line that is not JSON-RPC",
        "a message with neither an id nor a method",
        "an unreadable session update",
        "an unreadable permission request",
    ] {
        match next(&events) {
            Event::Unreadable(problem) => assert!(problem.starts_with(expected), "{problem}"),
            other => panic!("expected {expected:?}, got {other:?}"),
        }
    }

    assert_eq!(said(&events), "bad permission answered -32602");
    assert_eq!(
        next(&events),
        Event::TurnEnded(TurnEnd::Stopped {
            reason: StopReason::EndTurn,
            usage: None,
            cost: None,
        })
    );
}

#[test]
fn odd_text_and_ids_on_the_wire_are_read_as_far_as_they_can_be_and_said() {
    let (agent, events) = start("wire-oddities").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    // Cut in the middle of an emoji: the half is replaced, and the message kept.
    assert_eq!(said(&events), "cut \u{FFFD}");

    // Not UTF-8: replaced too, and the run says so.
    match next(&events) {
        Event::Unreadable(problem) => {
            assert!(problem.starts_with("bytes that are not UTF-8"), "{problem}");
        }
        other => panic!("expected the bytes said, got {other:?}"),
    }
    assert_eq!(said(&events), "caf\u{FFFD}");

    // More of them in the same turn are not said again.
    assert_eq!(said(&events), "th\u{FFFD}");

    // A reply to a request already answered is dropped, and so is Grok's skills reload
    // (issue #347); one to an id never used, the next one not used yet, or any other string
    // id, is said.
    for expected in ["999", "the next id", "\"skills-reloaded\""] {
        match next(&events) {
            Event::Unreadable(problem) => assert!(
                problem.starts_with("a reply to no request of Postil's (id ")
                    && (expected == "the next id"
                        || problem.ends_with(&format!("(id {expected})"))),
                "{expected}: {problem}"
            ),
            other => panic!("expected the reply said, got {other:?}"),
        }
    }

    // The prompt's id echoed as a string still ends its turn.
    assert_eq!(
        next(&events),
        Event::TurnEnded(TurnEnd::Stopped {
            reason: StopReason::EndTurn,
            usage: None,
            cost: None,
        })
    );
}

#[test]
fn a_reply_id_is_the_app_s_request_number_however_it_is_written() {
    for (id, number) in [
        (serde_json::json!(3), Some(3)),
        (serde_json::json!(3.0), Some(3)),
        (serde_json::json!("3"), Some(3)),
        (serde_json::json!(3.5), None),
        (serde_json::json!(-1), None),
        (serde_json::json!(-1.0), None),
        (serde_json::json!(""), None),
        (serde_json::json!("3a"), None),
        (serde_json::json!("+3"), None),
        (
            serde_json::json!(9_007_199_254_740_991.0),
            Some(9_007_199_254_740_991),
        ),
        (serde_json::json!(9_007_199_254_740_992.0), None),
        (serde_json::json!(null), None),
        (serde_json::json!([3]), None),
    ] {
        assert_eq!(request_number(&id), number, "{id}");
    }
}

#[test]
fn lone_surrogate_escapes_are_mended_and_everything_else_is_left_alone() {
    for (line, mended) in [
        (r#""a\ud83d""#, r#""a\uFFFD""#),
        (r#""\udc00b""#, r#""\uFFFDb""#),
        (r#""\ud83d\ude00""#, r#""\ud83d\ude00""#),
        (r#""\ud83d\u0041""#, r#""\uFFFD\u0041""#),
        // Past a pair, or a lone half, further in: each is read where it is.
        (r#""ab\ud83d\ude00\ud83d""#, r#""ab\ud83d\ude00\uFFFD""#),
        (r#""ab\ud83dc\udc00""#, r#""ab\uFFFDc\uFFFD""#),
        // A low half's digits after a `u` that is text, not an escape: no pair.
        (r#""\ud83dxudc00""#, r#""\uFFFDxudc00""#),
        (r#""\\ud83d""#, r#""\\ud83d""#),
        (r#""\\\ud83d""#, r#""\\\uFFFD""#),
        (r#""é\ud83dé""#, r#""é\uFFFDé""#),
        (r#""\u00e9\ud8""#, r#""\u00e9\ud8""#),
        ("plain", "plain"),
    ] {
        assert_eq!(mend_lone_surrogates(line), mended, "{line}");
    }

    let parsed: String = serde_json::from_str(&mend_lone_surrogates(r#""cut \ud83d""#)).unwrap();
    assert_eq!(parsed, "cut \u{FFFD}");
}

#[test]
fn an_error_answering_a_cancelled_prompt_ends_the_turn_cancelled() {
    let (agent, events) = start("cancel-error").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    assert_eq!(agent.cancel().unwrap(), Vec::<usize>::new());
    assert_eq!(
        next(&events),
        Event::TurnEnded(TurnEnd::Stopped {
            reason: StopReason::Cancelled,
            usage: None,
            cost: None,
        })
    );
}

#[test]
fn a_request_between_turns_is_answered_cancelled_and_never_shown() {
    let (agent, events) = start("between-turns").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    assert!(matches!(next(&events), Event::TurnEnded(_)));
    // The request and an update came before this, and no event of either.
    match next(&events) {
        Event::Unreadable(problem) => assert!(problem.contains("not json"), "{problem}"),
        other => panic!("expected the marker line, got {other:?}"),
    }

    agent.prompt(&[text("y")]).unwrap();
    said(&events);
    said(&events);
    assert_eq!(said(&events), "between turns: cancelled");
    assert!(matches!(next(&events), Event::TurnEnded(_)));
}

#[test]
fn a_second_request_with_an_open_id_is_refused_and_the_first_stays_open() {
    let (agent, events) = start("same-id").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    assert_eq!(said(&events), "got x");
    assert_eq!(said(&events), "prompt 1");

    let first = match next(&events) {
        Event::Permission(first) => first,
        other => panic!("expected the first request, got {other:?}"),
    };
    match next(&events) {
        Event::Unreadable(problem) => {
            assert!(
                problem.contains("second request with the open id 500"),
                "{problem}"
            );
        }
        other => panic!("expected the refusal, got {other:?}"),
    }

    assert_eq!(said(&events), "the second: -32600");
    assert!(matches!(next(&events), Event::TurnEnded(_)));
    drop(first);
}

#[test]
fn a_refused_prompt_ends_the_turn_with_the_agent_s_message() {
    let (agent, events) = start("refuse-prompt").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    assert_eq!(
        next(&events),
        Event::TurnEnded(TurnEnd::Failed(
            "the agent refused session/prompt: model overloaded (-32603)".to_owned()
        ))
    );
}

#[test]
fn a_repository_path_that_is_not_utf8_is_refused_before_an_agent_starts() {
    use std::os::unix::ffi::OsStrExt as _;

    let search_path = std::env::var_os("PATH").expect("PATH is set");
    let launch = Launch {
        // Not there: an agent started would fail as not found.
        command: "postil-no-such-agent",
        cwd: Path::new(OsStr::from_bytes(b"/tmp/caf\xe9")),
        search_path: &search_path,
        mcp_servers: &[],
        timeout: WAIT,
        sandbox: crate::sandbox::SandboxMode::None,
        branch: None,
        read_only: false,
    };

    let error = Agent::spawn(&launch, drop).unwrap_err().to_string();
    assert!(error.contains("is not UTF-8"), "{error}");
}

#[test]
fn a_request_or_a_reply_too_long_to_read_is_answered_all_the_same() {
    let (agent, events) = start("long-request").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    assert!(matches!(next(&events), Event::Unreadable(problem)
        if problem.starts_with("a line longer than 1048576 bytes, skipped")));
    assert_eq!(said(&events), format!("answered {}", wire::INVALID_REQUEST));
    assert!(matches!(
        next(&events),
        Event::TurnEnded(TurnEnd::Stopped { .. })
    ));

    let (agent, events) = start("long-reply").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    assert!(matches!(next(&events), Event::Unreadable(_)));
    assert!(
        matches!(next(&events), Event::TurnEnded(TurnEnd::Failed(why))
            if why.contains("a line longer than 1048576 bytes, skipped")),
    );
}

#[test]
fn an_error_with_a_null_id_ends_the_turn_it_can_only_answer() {
    let (agent, events) = start("null-id-error").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    assert_eq!(
        next(&events),
        Event::TurnEnded(TurnEnd::Failed(
            "the agent refused session/prompt: Parse error (-32700)".to_owned()
        ))
    );

    // The session goes on: the next prompt is answered as usual.
    assert!(!matches!(
        agent.prompt(&[text("y")]),
        Err(Error::TurnRunning)
    ));
}

#[test]
fn an_error_with_a_null_id_after_an_answer_leaves_the_turn_running() {
    let (agent, events) = start("null-id-after-answer").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    let Event::Permission(request) = next(&events) else {
        panic!("expected a permission request");
    };
    agent.answer_permission(request.number, "once").unwrap();

    // The error may answer the app's answer, not the prompt: reported, and the turn goes on.
    let Event::Unreadable(what) = next(&events) else {
        panic!("expected the error reported as unreadable");
    };
    assert!(what.starts_with("an error answering no request"), "{what}");
    assert_eq!(said(&events), "still working");
    assert!(matches!(
        next(&events),
        Event::TurnEnded(TurnEnd::Stopped { .. })
    ));
}

#[test]
fn an_error_with_a_null_id_after_a_turn_end_cancel_leaves_the_next_turn_running() {
    let (agent, events) = start("null-id-after-turn-end").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    assert!(matches!(next(&events), Event::Permission(_)));
    assert!(matches!(
        next(&events),
        Event::TurnEnded(TurnEnd::Stopped { .. })
    ));

    // The turn's end answered the open request `cancelled`, a line that gets no answer:
    // the next prompt does not stand alone, so the error may be that line's.
    agent.prompt(&[text("y")]).unwrap();
    said(&events);
    said(&events);

    let Event::Unreadable(what) = next(&events) else {
        panic!("expected the error reported as unreadable");
    };
    assert!(what.starts_with("an error answering no request"), "{what}");
    assert_eq!(said(&events), "still working");
    assert!(matches!(
        next(&events),
        Event::TurnEnded(TurnEnd::Stopped { .. })
    ));
}

#[test]
fn an_error_with_a_null_id_after_a_reply_between_turns_leaves_the_next_turn_running() {
    let (agent, events) = start("null-id-after-reply-between-turns").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    assert!(matches!(next(&events), Event::TurnEnded(_)));
    let Event::Unreadable(marker) = next(&events) else {
        panic!("expected the marker line");
    };
    assert!(marker.contains("not json"), "{marker}");

    // The app answered the request between turns: the next prompt does not stand alone.
    agent.prompt(&[text("y")]).unwrap();
    said(&events);
    said(&events);

    let what = match next(&events) {
        Event::Unreadable(what) => what,
        other => panic!("expected the error reported as unreadable, got {other:?}"),
    };
    assert!(what.starts_with("an error answering no request"), "{what}");
    assert_eq!(said(&events), "still working");
    assert!(matches!(
        next(&events),
        Event::TurnEnded(TurnEnd::Stopped { .. })
    ));
}

/// The writer's count of what the agent has read, line by line: a line that gets no answer
/// spoils the next prompt's standing alone unless the agent read it before a turn ended.
#[test]
fn a_prompt_stands_alone_only_once_every_unanswered_line_was_read() {
    let mut state = State::default();
    state.wrote(Line::Prompt);
    assert_eq!(state.last_written, Written::Prompt, "the first prompt");
    state.wrote(Line::Request);
    assert_eq!(state.last_written, Written::Other);

    // A permission answered mid-turn: read before the turn's end, which waited on it.
    state.wrote(Line::Reply);
    state.turn_ended();
    state.wrote(Line::Prompt);
    assert_eq!(state.last_written, Written::Prompt, "the answer was read");

    // A cancel written as the turn ended, past its prompt: the agent may not have read it.
    state.wrote(Line::Unanswered);
    state.turn_ended();
    state.wrote(Line::Prompt);
    assert_eq!(
        state.last_written,
        Written::Other,
        "the cancel crossed the end"
    );

    // Once that prompt's turn ends, the cancel before it was read.
    state.turn_ended();
    state.wrote(Line::Prompt);
    assert_eq!(state.last_written, Written::Prompt);
}

#[test]
fn an_error_reply_of_another_shape_still_ends_the_turn() {
    let (agent, events) = start("odd-error").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    assert_eq!(
        next(&events),
        Event::TurnEnded(TurnEnd::Failed(
            "the agent refused session/prompt: no code here (0)".to_owned()
        ))
    );
}

#[test]
fn an_agent_that_exits_mid_turn_reports_its_last_words_and_calls_fail() {
    let (agent, events) = start("exit-mid-turn").unwrap();
    agent.prompt(&[text("x")]).unwrap();
    said(&events);
    said(&events);

    assert_eq!(
        next(&events),
        Event::Exited {
            stderr: "panicked at the model".to_owned()
        }
    );

    // Twice: a prompt to a gone agent must not leave a turn behind that makes the next
    // one fail as "a turn is running".
    for attempt in ["y", "z"] {
        match agent.prompt(&[text(attempt)]) {
            Err(Error::AgentExited { stderr }) => assert_eq!(stderr, "panicked at the model"),
            other => panic!("{attempt}: expected AgentExited, got {other:?}"),
        }
    }
}

#[test]
fn start_up_failures_name_the_step_and_the_fix() {
    let silent = start_command(&command("silent"), Duration::from_millis(300));
    assert!(
        matches!(
            silent,
            Err(Error::AgentSilent {
                step: "initialize",
                ..
            })
        ),
        "{silent:?}"
    );

    let unreadable = start("no-session-id").unwrap_err().to_string();
    assert!(
        unreadable.contains("unreadable reply to session/new"),
        "{unreadable}"
    );

    let version = start("version-2").unwrap_err().to_string();
    assert!(version.contains("speaks ACP version 2"), "{version}");
}

#[test]
fn dropping_the_agent_ends_its_process_group_and_its_events() {
    let dir = TempDir::new("acp-drop");
    let pid_file = dir.path().join("child.pid");
    let command = format!("{} {}", command("spawns-child"), pid_file.display());
    let (agent, events) = start_command(&command, WAIT).unwrap();
    let pid = fs::read_to_string(&pid_file).unwrap();

    let alive = || {
        Command::new("/bin/kill")
            .args(["-0", &pid])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    assert!(alive(), "the grandchild runs while the agent does");

    drop(agent);
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while alive() {
        assert!(
            std::time::Instant::now() < deadline,
            "the grandchild went with the agent"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // The reader ends without reporting an exit the app caused itself.
    assert!(matches!(
        events.recv_timeout(WAIT),
        Err(RecvTimeoutError::Disconnected)
    ));
}

#[test]
fn only_the_end_of_standard_error_is_kept() {
    let tail = Mutex::new(Vec::new());
    let long = "x".repeat(STDERR_TAIL) + "the end";
    keep_tail(long.as_bytes(), &tail);

    let kept = tail.into_inner().unwrap();
    assert_eq!(kept.len(), STDERR_TAIL);
    assert!(kept.ends_with(b"the end"));
}

#[test]
fn standard_error_is_read_on_after_an_interrupted_read_but_not_after_a_failed_one() {
    // A signal on a real pipe cannot be timed into a read, so the read is made to fail.
    let interrupted = std::io::Error::from(ErrorKind::Interrupted);
    let stderr = Read::chain(
        Read::chain(&b"before "[..], FailsOnce(Some(interrupted))),
        &b"after"[..],
    );

    let tail = Mutex::new(Vec::new());
    keep_tail(stderr, &tail);
    assert_eq!(tail.into_inner().unwrap(), b"before after");

    // Any other error ends the reading: retrying it could spin forever on a broken pipe.
    let broken = std::io::Error::from(ErrorKind::BrokenPipe);
    let stderr = Read::chain(
        Read::chain(&b"before "[..], FailsOnce(Some(broken))),
        &b"after"[..],
    );

    let tail = Mutex::new(Vec::new());
    keep_tail(stderr, &tail);
    assert_eq!(tail.into_inner().unwrap(), b"before ");
}

/// A reader whose first read fails with its error, and whose later reads end the input.
struct FailsOnce(Option<std::io::Error>);

impl Read for FailsOnce {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        self.0.take().map_or(Ok(0), Err)
    }
}

#[test]
fn long_lines_are_cut_on_a_character_boundary_in_messages() {
    let line = "é".repeat(300);
    let cut = excerpt(&line);
    assert_eq!(cut, format!("{}...", "é".repeat(200)));
    assert_eq!(excerpt("  short \n"), "short");
}

#[test]
fn a_starting_agent_can_be_stopped_from_another_thread() {
    let dir = TempDir::new("acp-silent");
    let pid_file = dir.path().join("silent.pid");
    make_fifo(&pid_file);

    let search_path = std::env::var_os("PATH").expect("PATH is set");
    let command = format!("{} {}", command("silent"), pid_file.display());
    let launch = Launch {
        command: &command,
        cwd: Path::new(env!("CARGO_MANIFEST_DIR")),
        search_path: &search_path,
        mcp_servers: &[],
        // Far longer than the test: only the stop can end the wait.
        timeout: Duration::from_secs(600),
        sandbox: crate::sandbox::SandboxMode::None,
        branch: None,
        read_only: false,
    };

    let starting = Agent::spawn(&launch, |_| {}).unwrap();
    let stopper = starting.stopper();
    let opening = thread::spawn(move || starting.open_session(&SessionAsk::default()));

    // The agent writes its pid once it runs; then it never answers.
    let pid = read_fifo(&pid_file, WAIT);
    stopper.stop();
    assert!(matches!(
        opening.join().unwrap(),
        Err(Error::AgentExited { .. })
    ));

    let alive = Command::new("/bin/kill")
        .args(["-0", &pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success();
    assert!(!alive, "the stopped agent is gone");
    stopper.stop();
}

/// JSON-RPC matches a reply to its request by id, so the ids of one connection must all
/// differ, whatever order the app's requests come in.
#[test]
fn every_request_of_a_connection_gets_an_id_of_its_own() {
    let mut state = State::default();
    let (caller, _replies) = mpsc::sync_channel(1);
    let call = state.register(caller).unwrap();
    let turn = state.new_id().unwrap();
    let next = state.new_id().unwrap();

    assert!(
        call != turn && turn != next && call != next,
        "{call} {turn} {next}"
    );
}

#[test]
fn an_agent_that_exited_is_not_alive() {
    let (agent, events) = start("exit-after-turn").unwrap();
    assert!(agent.is_alive());
    agent.prompt(&[text("x")]).unwrap();

    loop {
        if let Event::Exited { .. } = next(&events) {
            break;
        }
    }

    assert!(!agent.is_alive());
}

#[test]
fn an_agent_that_closes_its_input_and_runs_on_is_ended_with_its_turn() {
    let (agent, events) = start("close-stdin").unwrap();
    // Queued at once; the writer's write then fails.
    agent.prompt(&[text("x")]).unwrap();

    // Rarely, under load, the agent's input is not closed yet when that write is made: it
    // is taken into the pipe, and no reply ever comes. The next write fails; the cancel the
    // engineer would press is that write.
    let exited = events
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_else(|_| {
            drop(agent.cancel());
            next(&events)
        });

    // Nothing can reach the agent any more, so it is ended: its output ends, and so does
    // the turn, which no reply would ever end.
    assert!(matches!(exited, Event::Exited { .. }), "{exited:?}");
    assert!(!agent.is_alive(), "the runner starts a fresh agent");
    assert!(
        matches!(agent.prompt(&[text("y")]), Err(Error::AgentExited { .. })),
        "exited, not a turn still running"
    );
}

#[test]
fn wait_available_commands_and_cancel_permission_work_end_to_end() {
    let (agent, _events) = start("available-commands").unwrap();
    let commands = agent
        .wait_available_commands(WAIT)
        .expect("available commands received");
    let names: Vec<&str> = commands.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["review", "plan"]);

    let (perm_agent, perm_events) = start("turn").unwrap();
    let responder = perm_agent.permission_responder();
    perm_agent.prompt(&[text("do something")]).unwrap();

    let req = loop {
        match perm_events.recv_timeout(WAIT).unwrap() {
            Event::Permission(req) => break req,
            Event::Update(_) => {}
            other => panic!("unexpected event before permission: {other:?}"),
        }
    };

    responder.cancel_permission(req.number).unwrap();
    let end = loop {
        match perm_events.recv_timeout(WAIT).unwrap() {
            Event::TurnEnded(end) => break end,
            Event::Update(_) => {}
            other => panic!("unexpected event after cancel_permission: {other:?}"),
        }
    };
    assert!(matches!(end, TurnEnd::Stopped { .. }), "{end:?}");
}

/// A real agent answers a prompt over a real session. Ignored unless asked for, with
/// `POSTIL_REAL_AGENT` holding an agent's command (one of `agents::BUILT_IN`), because it
/// needs the agent installed and signed in, and spends a turn of its model:
/// `POSTIL_REAL_AGENT='grok agent stdio' cargo test real_agent -- --ignored`.
#[test]
#[ignore = "needs a signed-in agent's command in POSTIL_REAL_AGENT"]
fn a_real_agent_answers_a_prompt() {
    let command = std::env::var("POSTIL_REAL_AGENT").expect("POSTIL_REAL_AGENT is set");
    let (agent, events) = start_command(&command, Duration::from_secs(120)).unwrap();

    agent
        .prompt(&[text(
            "Reply with the single word pong. Do not use any tools.",
        )])
        .unwrap();

    let mut reply = String::new();
    let end = loop {
        match events.recv_timeout(Duration::from_secs(300)).unwrap() {
            Event::Update(SessionUpdate::AgentMessageChunk {
                content: ContentBlock::Text { text },
                ..
            }) => reply.push_str(&text),
            Event::TurnEnded(end) => break end,
            Event::Exited { stderr } => panic!("the agent exited: {stderr}"),
            Event::Update(_)
            | Event::Permission(_)
            | Event::Question(_)
            | Event::Withdrawn { .. }
            | Event::Unreadable(_) => {}
        }
    };

    assert!(
        matches!(
            end,
            TurnEnd::Stopped {
                reason: StopReason::EndTurn,
                ..
            }
        ),
        "{end:?}: {reply}"
    );
    assert!(reply.to_lowercase().contains("pong"), "{reply}");
}

/// Grok whose remote settings never come (offline, or remote settings off) may keep its
/// sessions in Auto mode, where Postil's gates see none of its tool calls: neither a new
/// session nor a reopened one is handed on, though the reopen itself succeeded.
#[test]
fn grok_whose_settings_never_come_is_not_started() {
    let dir = TempDir::new("acp-grok-quiet");
    let with = |scenario: &str| {
        format!(
            "node {} {scenario} {}",
            fake_agent().display(),
            sessions_file(&dir).display()
        )
    };
    let quiet = |error: Error| {
        assert!(
            matches!(&error, Error::AgentProtocol(problem)
            if problem.contains("remote settings did not arrive")),
            "{error:?}"
        );
    };

    quiet(open(&with("grok-quiet"), None).map(|_| ()).unwrap_err());

    let (first, _events) = open(&with("pipeline-grok-exits"), None).unwrap();
    let session = first.agent.session_id().to_owned();
    drop(first);

    quiet(
        open(&with("grok-quiet"), Some(&session))
            .map(|_| ())
            .unwrap_err(),
    );
}

/// An agent whose reply to the mode Postil set names another mode still in effect is not
/// handed on: it would decide its own tool calls.
#[test]
fn an_agent_left_in_a_mode_that_does_not_ask_is_not_started() {
    let error = start("claude-mode-stuck").map(|_| ()).unwrap_err();
    assert!(
        matches!(&error, Error::AgentProtocol(problem)
            if problem.contains("permission mode is auto after Postil set it to default")),
        "{error:?}"
    );
}

/// Sends `words` and returns what the agent said in the turn, and how the turn ended.
fn turn_ending(agent: &Agent, events: &Receiver<Event>, words: &str) -> (Vec<String>, TurnEnd) {
    agent.prompt(&[text(words)]).unwrap();
    let mut told = Vec::new();
    loop {
        match next(events) {
            Event::Update(SessionUpdate::AgentMessageChunk {
                content: ContentBlock::Text { text },
                ..
            }) => told.push(text),
            Event::TurnEnded(end) => return (told, end),
            _ => {}
        }
    }
}

/// An agent that leaves the mode that asks during a turn, and says so, is put back at once;
/// one that leaves it between turns without a word is put back before its next prompt. Both
/// through the mode select of its settings, or through `session/set_mode` for an adapter that
/// has none and lists `modes` instead.
#[test]
fn an_agent_that_leaves_the_mode_that_asks_is_put_back() {
    for scenario in ["claude-drifts", "claude-old-modes"] {
        let (agent, events) = start(scenario).unwrap();
        let (told, end) = turn_ending(&agent, &events, "one");
        assert!(
            matches!(
                end,
                TurnEnd::Stopped {
                    reason: StopReason::EndTurn,
                    ..
                }
            ),
            "{scenario}: {end:?}"
        );

        let modes: Vec<&String> = told
            .iter()
            .filter(|said| said.starts_with("mode "))
            .collect();
        assert_eq!(
            modes,
            ["mode default", "mode default"],
            "{scenario}: {told:?}"
        );

        let (told, _) = turn_ending(&agent, &events, "two");
        assert!(
            told.contains(&"mode default".to_owned()),
            "{scenario}: {told:?}"
        );
        assert!(agent.is_alive(), "{scenario}");
    }
}

/// An agent that leaves the mode that asks and refuses to go back has its turn stopped, which
/// ends failed saying why; it is prompted no more, and counts as gone, so a kept one is
/// started again.
#[test]
fn an_agent_that_refuses_to_go_back_to_the_mode_that_asks_is_stopped() {
    let (agent, events) = start("claude-drifts-refused").unwrap();
    let (_, end) = turn_ending(&agent, &events, "one");

    let TurnEnd::Failed(why) = end else {
        panic!("{end:?}");
    };
    assert!(
        why.contains("left the permission mode that asks")
            && why.contains("refused to go back to the permission mode default"),
        "{why}"
    );

    assert!(!agent.is_alive());
    let error = agent.prompt(&[text("two")]).unwrap_err();
    assert!(
        matches!(&error, Error::AgentProtocol(problem) if problem.contains("refused to go back")),
        "{error:?}"
    );
}

/// The second session Grok opens to regate a reopened one is deleted from its store once the
/// regate is done, by the id Grok gave it, as it holds no turn: the reopened session, and any
/// other in the store, stays.
#[test]
fn grok_s_throwaway_session_is_deleted_and_no_other() {
    let dir = TempDir::new("acp-grok-store");
    let store = dir.path().join("sessions");
    let command = format!(
        "node {} pipeline-grok-exits {} {}",
        fake_agent().display(),
        sessions_file(&dir).display(),
        store.display()
    );

    let group = store.join(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .to_string_lossy()
            .replace('%', "%25")
            .replace('/', "%2F"),
    );
    let other = group.join("someone-else-s");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("summary.json"), "{}").unwrap();

    let (first, _events) = open(&command, None).unwrap();
    let session = first.agent.session_id().to_owned();
    drop(first);
    assert!(group.join(&session).join("summary.json").exists());

    let (sender, _events) = mpsc::channel();
    let search_path = std::env::var_os("PATH").expect("PATH is set");
    let launch = Launch {
        command: &command,
        cwd: Path::new(env!("CARGO_MANIFEST_DIR")),
        search_path: &search_path,
        mcp_servers: &[],
        timeout: WAIT,
        sandbox: crate::sandbox::SandboxMode::None,
        branch: None,
        read_only: false,
    };

    let again = Agent::spawn(&launch, move |event| drop(sender.send(event)))
        .unwrap()
        .with_grok_sessions(store.clone())
        .reopen_session(&session, &on_pro())
        .unwrap();
    assert_eq!(again.reopened, Reopened::Resumed);

    let mut left: Vec<String> = fs::read_dir(&group)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();

    let mut expected = vec![session, "someone-else-s".to_owned()];
    expected.sort();
    assert_eq!(left, expected, "only the throwaway session is gone");
}

/// The mode Postil sets again before a prompt is answered before the prompt goes out: an
/// agent that refuses it, or does not answer it in time, is never prompted. Its turn fails
/// saying why, and it counts as gone, so a kept one is started again.
#[test]
fn a_prompt_waits_for_the_mode_and_is_never_sent_to_an_agent_that_refuses_it() {
    for (scenario, why) in [
        ("claude-refuses-reassert", "mode locked"),
        ("claude-mute-reassert", "did not answer"),
    ] {
        let (agent, events) = start(scenario).unwrap();
        let (told, end) = turn_ending(&agent, &events, "one");
        assert!(
            told.is_empty(),
            "{scenario}: prompted all the same: {told:?}"
        );

        let TurnEnd::Failed(problem) = end else {
            panic!("{scenario}: {end:?}");
        };
        assert!(
            problem.contains("did not send the prompt") && problem.contains(why),
            "{scenario}: {problem}"
        );

        assert!(!agent.is_alive(), "{scenario}");
        assert!(agent.prompt(&[text("two")]).is_err(), "{scenario}");
    }
}

/// A turn cancelled while its prompt waits for the mode's reply ends as cancelled, the prompt
/// unsent, and the agent takes the next one.
#[test]
fn a_turn_cancelled_before_its_prompt_went_out_ends_cancelled() {
    let (agent, events) = start("claude-slow-reassert").unwrap();
    agent.prompt(&[text("one")]).unwrap();
    assert_eq!(agent.cancel().unwrap(), Vec::<usize>::new());

    loop {
        match next(&events) {
            Event::Update(SessionUpdate::AgentMessageChunk { .. }) => {
                panic!("the cancelled prompt was sent")
            }
            Event::TurnEnded(end) => {
                assert!(
                    matches!(
                        end,
                        TurnEnd::Stopped {
                            reason: StopReason::Cancelled,
                            ..
                        }
                    ),
                    "{end:?}"
                );
                break;
            }
            _ => {}
        }
    }

    let (told, _) = turn_ending(&agent, &events, "two");
    assert!(told.contains(&"got two".to_owned()), "{told:?}");
}
