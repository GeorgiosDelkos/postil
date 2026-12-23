use super::*;

/// A tool call `id` of kind `tool` that ended with `exit`, after nothing else.
fn call(id: &str, tool: &str, command: Option<&str>, exit: Option<i64>) -> Entry {
    entry(&serde_json::json!({
        "kind": "tool", "id": id, "title": command.unwrap_or("Edit a.txt"), "tool": tool,
        "status": "completed", "places": [], "output": [], "command": command, "exit": exit,
    }))
}

fn ran(id: &str, command: &str, exit: i64) -> Entry {
    call(id, "execute", Some(command), Some(exit))
}

fn edited(id: &str) -> Entry {
    call(id, "edit", None, None)
}

fn entry(value: &serde_json::Value) -> Entry {
    serde_json::from_value(value.clone()).unwrap()
}

/// A report that claims `checks`.
fn report(checks: &[(&str, Claimed)]) -> Report {
    Report {
        steps: Vec::new(),
        checks: checks
            .iter()
            .map(|(command, result)| crate::report::Check {
                command: (*command).to_owned(),
                result: result.clone(),
            })
            .collect(),
        cut: 0,
        block: String::new(),
    }
}

/// A turn: its entries, and what it claims.
type Turn<'a> = (&'a [Entry], &'a [(&'a str, Claimed)]);

/// The checks of `turns`.
fn checks_of(turns: &[Turn<'_>]) -> Vec<Check> {
    let mut evidence = Evidence::default();
    for (entries, claims) in turns {
        evidence.read(entries, Some(&report(claims)));
    }

    evidence.checks()
}

fn text(checks: &[Check]) -> String {
    verification(checks, &[]).unwrap_or_default()
}

/// What the log holds is said of a command, whatever the agent claims of it.
#[test]
fn the_log_wins_over_the_claim() {
    let checks = checks_of(&[(
        &[
            ran("1", "cargo test", 101),
            ran("2", "cargo  fmt", 0),
            ran("3", "scripts/check.sh", 0),
        ],
        &[
            ("cargo test", Claimed::Passed),
            (" cargo fmt ", Claimed::Failed),
            ("scripts/check.sh", Claimed::Passed),
            ("cargo doc", Claimed::Passed),
        ],
    )]);
    assert_eq!(
        text(&checks),
        "- Failed: `cargo test`\n- Passed: `cargo fmt`\n- Passed: `scripts/check.sh`\n\
         - Passed by the agent's word, not in its log: `cargo doc`"
    );
    assert_eq!(
        unproven(&checks).as_deref(),
        Some("the check `cargo test` failed")
    );
}

/// A command counts by its last run: one that failed and then passed passed, and the other way
/// round it failed, also when no agent claims it.
#[test]
fn a_command_counts_by_its_last_run() {
    let fixed = checks_of(&[(
        &[
            ran("1", "cargo test", 1),
            edited("2"),
            ran("3", "cargo test", 0),
        ],
        &[],
    )]);
    assert_eq!(text(&fixed), "- Passed: `cargo test`");
    assert_eq!(unproven(&fixed), None);

    let broken = checks_of(&[(
        &[
            ran("1", "cargo test", 0),
            edited("2"),
            ran("3", "cargo test", 1),
        ],
        &[],
    )]);
    assert_eq!(text(&broken), "");
    assert_eq!(
        unproven(&broken).as_deref(),
        Some("the check `cargo test` failed")
    );
}

/// The turns of the work are read as one: a later one's edit makes an earlier one's check stale,
/// a later one's claim is met by an earlier one's call, and the same call id in two turns is two
/// calls.
#[test]
fn the_turns_of_the_work_are_read_as_one() {
    let checks = checks_of(&[
        (&[ran("1", "make check", 0), ran("2", "cargo test", 0)], &[]),
        (&[edited("1")], &[("make check", Claimed::Passed)]),
    ]);
    assert_eq!(
        text(&checks),
        "- Passed, before a later edit: `make check`\n\
         - Passed, before a later edit: `cargo test`"
    );
    assert_eq!(unproven(&checks), None);
}

/// Work whose log shows no check that ended is not known to hold, and neither is one whose agent
/// says a check failed that its log does not show.
#[test]
fn work_with_no_check_in_its_log_is_unproven() {
    let none = "the run log shows no check that ran to its end";
    let started = entry(&serde_json::json!({
        "kind": "tool", "id": "1", "title": "t", "tool": "execute", "status": "in_progress",
        "places": [], "output": [], "command": "cargo test",
    }));
    for turn in [vec![], vec![ran("1", "git status", 0)], vec![started]] {
        assert_eq!(unproven(&checks_of(&[(&turn, &[])])).as_deref(), Some(none));
    }

    let said = checks_of(&[(&[], &[("cargo test", Claimed::Passed)])]);
    assert_eq!(unproven(&said).as_deref(), Some(none));

    let failed = checks_of(&[(
        &[ran("1", "cargo fmt", 0)],
        &[("cargo test", Claimed::Failed)],
    )]);
    assert_eq!(
        unproven(&failed).as_deref(),
        Some("the check `cargo test` failed, the agent says")
    );
}

/// A call whose agent gave no command is known by its title, alone or in backticks, and its state
/// comes from its later reports.
#[test]
fn a_call_with_no_command_goes_by_its_title() {
    let started = entry(&serde_json::json!({
        "kind": "tool", "id": "1", "title": "`cargo test`", "tool": "execute",
        "status": "pending", "places": [], "output": [],
    }));
    let ended = entry(&serde_json::json!({
        "kind": "toolUpdate", "id": "1", "status": "failed",
    }));
    let claims: &[(&str, Claimed)] = &[("cargo test", Claimed::Passed)];
    let unfinished = checks_of(&[(std::slice::from_ref(&started), claims)]);
    assert_eq!(unfinished[0].state, State::Unfinished);
    assert_eq!(
        checks_of(&[(&[started, ended], claims)])[0].state,
        State::Failed
    );
}

/// A command that may hold a secret is in no text, claimed or not, and a backtick in one breaks
/// out of no code span.
#[test]
fn a_command_is_written_safely() {
    let secret = "API_TOKEN=abc cargo test";
    let checks = checks_of(&[(&[ran("1", secret, 1)], &[(secret, Claimed::Failed)])]);
    assert_eq!(text(&checks), "");
    assert_eq!(unproven(&checks).as_deref(), Some("a check failed"));

    let ticks = checks_of(&[(&[ran("1", "cargo test -- `backtick`", 0)], &[])]);
    assert_eq!(text(&ticks), "- Passed: `` cargo test -- `backtick` ``");
}
