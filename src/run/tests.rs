use super::*;
use crate::review::Finding;

#[test]
fn a_chain_s_debug_output_counts_its_findings_and_never_shows_their_text() {
    let chain = Chain {
        stage: Stage {
            of: "R1".to_owned(),
            reviewer: 2,
            reviewers: 2,
        },
        reviewers: Vec::new(),
        work: Work {
            prompt: "secret note".to_owned(),
            reply: "secret reply".to_owned(),
            diffs: Vec::new(),
            report: None,
            memories: review::MemoryBlock::new(vec![review::MemoryNote {
                id: "mem_01A".to_owned(),
                kind: "gotcha".to_owned(),
                author: "5CrAuthor".to_owned(),
                summary: "secret summary".to_owned(),
                body: "secret body".to_owned(),
            }]),
        },
        notes: vec!["N1".to_owned()],
        files: Vec::new(),
        findings: vec![Finding {
            id: "F1".to_owned(),
            note: None,
            path: None,
            line: None,
            text: "secret finding".to_owned(),
            fix: Some("secret fix".to_owned()),
            memory: Some("mem_01A".to_owned()),
        }],
        memory: TeamMemory::Off,
    };
    let shown = format!("{chain:?}");
    assert!(
        shown.contains("reviewer: 2") && shown.contains("findings: 1"),
        "{shown}"
    );
    assert!(!shown.contains("secret"), "{shown}");
}

#[test]
fn is_read_only_tool_call_allows_read_only_hippius_mem_and_rejects_writes() {
    let reads = |kind, title| is_read_only_tool_call(kind, title, None);
    assert!(reads(Some(ToolKind::Read), None));
    for allowed in [
        "hippius-mem__recall",
        "mcp__hippius-mem__get",
        "hippius-mem__history",
        "hippius-mem:recall",
        "mcp:hippius-mem/get",
        "Hippius-Mem.History",
    ] {
        assert!(reads(Some(ToolKind::Other), Some(allowed)), "{allowed}");
    }
    assert!(reads(None, Some("hippius_mem__brief")));
    // Mutating hippius-mem tools and non-memory Other/Edit/Execute tools stay rejected.
    for rejected in [
        "hippius-mem__remember",
        "hippius-mem__edit",
        "hippius-mem__forget",
        "hippius-mem__link",
        "hippius-mem__reconcile",
        "hippius-mem__redact",
        "hippius-mem__refresh",
        "use_tool",
        "bash",
    ] {
        assert!(
            !reads(Some(ToolKind::Other), Some(rejected)),
            "must stay rejected: {rejected}"
        );
    }
    assert!(!reads(Some(ToolKind::Edit), Some("hippius-mem__recall")));
    // Fetch is rejected in read-only runs to prevent exfiltrating local files via URLs.
    assert!(!reads(Some(ToolKind::Fetch), None));
}

/// One tool reads and writes taste: a run that may only read is let through for the
/// actions that read, and never for one that writes or does not say.
#[test]
fn a_read_only_run_reads_taste_and_never_writes_it() {
    let taste = |input: Option<Value>| {
        is_read_only_tool_call(
            Some(ToolKind::Other),
            Some("mcp__hippius-mem__taste"),
            input.as_ref(),
        )
    };
    for action in ["list", "get", "consolidate", "proposals"] {
        assert!(
            taste(Some(serde_json::json!({ "action": action }))),
            "{action}"
        );
    }
    for action in ["append", "remove", "set", "accept", "deny", "adopt", "GET"] {
        let input = serde_json::json!({ "action": action, "topic": "rust", "rule": "r" });
        assert!(!taste(Some(input)), "must stay rejected: {action}");
    }
    assert!(!taste(None), "no arguments shown");
    assert!(!taste(Some(serde_json::json!({ "topic": "rust" }))));
    assert!(!taste(Some(serde_json::json!({ "action": 1 }))));
    // The arguments of a tool that only reads are not asked.
    assert!(is_read_only_tool_call(
        Some(ToolKind::Other),
        Some("hippius-mem__recall"),
        Some(&serde_json::json!({ "action": "append" })),
    ));
}
