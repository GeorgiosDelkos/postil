use super::*;

#[test]
fn parses_plan_and_sub_issues_from_conversational_reply() {
    let reply = "Here is the architectural plan after inspecting `src/site.rs`.\n\n\
        ```json\n\
        {\n\
          \"summary\": \"Add Planning Mode on the Hub\",\n\
          \"approach\": \"Reuse read-only Runner and PlanDocument\",\n\
          \"steps\": [{\"path\": \"src/plans.rs\", \"change\": \"Add PlanManager\"}],\n\
          \"invariants\": [\"Read-only exploration never edits files\"],\n\
          \"risks\": [\"Concurrent turns on same plan\"],\n\
          \"tests\": [\"Unit tests for persistence and parser\"],\n\
          \"subIssues\": [\n\
            {\"id\": \"S1\", \"title\": \"Backend plan storage\", \"summary\": \"Add plans.json\"}\n\
          ]\n\
        }\n\
        ```";
    let parsed = parse_plan_turn_reply(reply);
    assert!(parsed.prose.contains("inspecting `src/site.rs`"));
    assert!(!parsed.prose.contains("\"summary\""));
    let doc = parsed.document.expect("document parsed");
    assert_eq!(doc.summary, "Add Planning Mode on the Hub");
    assert_eq!(doc.steps.len(), 1);
    let subs = parsed.sub_issues.expect("sub issues parsed");
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].id, "S1");
    assert_eq!(subs[0].title, "Backend plan storage");
}

#[test]
fn manager_persists_creates_updates_and_deduplicates_source_issue() {
    let dir = crate::testing::TempDir::new("plans-persist");
    let tmp = dir.path().join("plans.json");
    let mgr = PlanManager::new(Some(tmp.clone()));
    let created = mgr
        .create(CreatePlanInput {
            repo_path: "/tmp/demo".to_owned(),
            repo_name: "demo".to_owned(),
            title: "Add planning mode".to_owned(),
            goal: "Plan before PR".to_owned(),
            labels: vec!["enhancement".to_owned(), "Enhancement".to_owned()],
            source_issue: Some(LinkedIssue {
                number: 42,
                title: "Add planning mode".to_owned(),
                url: "https://github.com/org/demo/issues/42".to_owned(),
                role: Some("source".to_owned()),
            }),
            agent: None,
            model: None,
        })
        .unwrap();
    assert_eq!(created.id, "P1");
    assert_eq!(created.labels, vec!["enhancement"]);

    // Re-creating for the same source issue returns the existing session.
    let dup = mgr
        .create(CreatePlanInput {
            repo_path: "/tmp/demo".to_owned(),
            repo_name: "demo".to_owned(),
            title: "Different title".to_owned(),
            goal: String::new(),
            labels: vec![],
            source_issue: Some(LinkedIssue {
                number: 42,
                title: "Add planning mode".to_owned(),
                url: "https://github.com/org/demo/issues/42".to_owned(),
                role: Some("source".to_owned()),
            }),
            agent: None,
            model: None,
        })
        .unwrap();
    assert_eq!(dup.id, "P1");

    // Update persists across reload.
    let updated = mgr
        .update(UpdatePlanPatch {
            id: "P1".to_owned(),
            title: Some("Add planning mode v2".to_owned()),
            goal: None,
            labels: None,
            status: None,
            document: None,
            sub_issues: None,
            accepted_proposals: None,
            agent: None,
            model: None,
        })
        .unwrap();
    assert_eq!(updated.title, "Add planning mode v2");

    // Reload from disk.
    let reloaded = PlanManager::new(Some(tmp));
    assert_eq!(reloaded.list().len(), 1);
    assert_eq!(reloaded.get("P1").unwrap().title, "Add planning mode v2");
}

#[test]
fn formats_plan_as_github_issue_markdown_with_alerts_and_children() {
    let mgr = PlanManager::new(None);
    let mut plan = mgr
        .create(CreatePlanInput {
            repo_path: "/tmp/demo".to_owned(),
            repo_name: "demo".to_owned(),
            title: "Plan feature".to_owned(),
            goal: String::new(),
            labels: vec![],
            source_issue: None,
            agent: None,
            model: None,
        })
        .unwrap();
    plan.document = Some(PlanDocument {
        summary: "Build X cleanly.".to_owned(),
        approach: "Modular approach.".to_owned(),
        steps: vec![PlanStep {
            path: Some("src/x.rs".to_owned()),
            change: "Implement X".to_owned(),
        }],
        invariants: vec!["Never mutate on read".to_owned()],
        risks: vec!["Timeout on slow repos".to_owned()],
        tests: vec!["cargo test".to_owned()],
    });
    let md = format_plan_as_issue_body(
        &plan,
        &[(
            "Child 1".to_owned(),
            101,
            "https://github.com/org/demo/issues/101".to_owned(),
        )],
    );
    assert!(md.contains("## Summary"));
    assert!(md.contains("- [ ] `src/x.rs` — Implement X"));
    assert!(md.contains("> [!IMPORTANT]"));
    assert!(md.contains("> [!WARNING]"));
    assert!(md.contains("- [ ] #101 — Child 1"));
}

#[test]
fn gates_publish_until_plan_is_complete_and_flags_empty_reply_errors() {
    let mgr = PlanManager::new(None);
    let plan = mgr
        .create(CreatePlanInput {
            repo_path: "/tmp/demo".to_owned(),
            repo_name: "demo".to_owned(),
            title: "Orchestrator".to_owned(),
            goal: "Single orchestrator".to_owned(),
            labels: vec![],
            source_issue: None,
            agent: None,
            model: None,
        })
        .unwrap();
    assert!(!plan.is_ready_to_publish());

    let prompt = planning_turn_prompt(
        &plan,
        "Draft plan",
        &[],
        &["src/run.rs".to_owned(), "src/site.rs".to_owned()],
        false,
    );
    assert!(prompt.contains("CRITICAL READ-ONLY TOOL RULE"));
    assert!(prompt.contains("- `src/run.rs`"));

    let tok = mgr.next_launch_token();
    mgr.begin_run(BeginPlanRun {
        id: &plan.id,
        role: PlanTurnRole::Planner,
        prompt: "Draft plan",
        run_id: tok.clone(),
        agent: Some("Antigravity"),
        model: None,
    })
    .unwrap();
    let (_, bound) = mgr.bind_active_run_id(&plan.id, &tok, "R1");
    assert!(bound);
    let after_empty = mgr
        .finish_run(FinishPlanRun {
            id: &plan.id,
            run_id: "R1",
            launch_token: &tok,
            role: PlanTurnRole::Planner,
            ok: true,
            reply: "   ",
            error: None,
            agent: Some("Antigravity".to_owned()),
            model: None,
        })
        .unwrap();
    assert!(after_empty.last_error.is_some());
    assert!(!after_empty.is_ready_to_publish());

    // Stale completion from an old run must not clobber a newer active run.
    let tok2 = mgr.next_launch_token();
    mgr.begin_run(BeginPlanRun {
        id: &plan.id,
        role: PlanTurnRole::Planner,
        prompt: "Second try",
        run_id: tok2.clone(),
        agent: Some("Antigravity"),
        model: None,
    })
    .unwrap();
    assert!(
        mgr.finish_run(FinishPlanRun {
            id: &plan.id,
            run_id: "R1",
            launch_token: &tok,
            role: PlanTurnRole::Planner,
            ok: true,
            reply: "stale reply",
            error: None,
            agent: None,
            model: None,
        })
        .is_none()
    );
    assert_eq!(mgr.get(&plan.id).unwrap().status, PlanStatus::Running);
    drop(mgr.take_active_run(&plan.id).unwrap());

    let updated = mgr
        .update(UpdatePlanPatch {
            id: plan.id.clone(),
            title: None,
            goal: None,
            labels: None,
            status: None,
            document: Some(Some(PlanDocument {
                summary: "Build orchestrator.".to_owned(),
                approach: "Use single coordinator.".to_owned(),
                steps: vec![],
                invariants: vec![],
                risks: vec![],
                tests: vec![],
            })),
            sub_issues: None,
            accepted_proposals: None,
            agent: None,
            model: None,
        })
        .unwrap();
    assert!(updated.is_ready_to_publish());
}

#[test]
fn explicit_json_null_clears_optional_plan_fields() {
    let mgr = PlanManager::new(None);
    let plan = mgr
        .create(CreatePlanInput {
            repo_path: "/tmp/demo".to_owned(),
            repo_name: "demo".to_owned(),
            title: "Clearable".to_owned(),
            goal: String::new(),
            labels: vec![],
            source_issue: None,
            agent: Some("Claude".to_owned()),
            model: Some("opus".to_owned()),
        })
        .unwrap();
    mgr.update(UpdatePlanPatch {
        id: plan.id.clone(),
        title: None,
        goal: None,
        labels: None,
        status: None,
        document: Some(Some(PlanDocument {
            summary: "Has doc.".to_owned(),
            approach: "Approach.".to_owned(),
            steps: vec![],
            invariants: vec![],
            risks: vec![],
            tests: vec![],
        })),
        sub_issues: None,
        accepted_proposals: None,
        agent: None,
        model: None,
    })
    .unwrap();
    let clear_patch: UpdatePlanPatch = serde_json::from_str(&format!(
        "{{\"id\":\"{}\",\"document\":null,\"agent\":null,\"model\":null}}",
        plan.id
    ))
    .unwrap();
    assert_eq!(clear_patch.document, Some(None));
    assert_eq!(clear_patch.agent, Some(None));
    assert_eq!(clear_patch.model, Some(None));
    let cleared = mgr.update(clear_patch).unwrap();
    assert!(cleared.document.is_none());
    assert!(cleared.agent.is_none());
    assert!(cleared.model.is_none());
    assert!(!cleared.is_ready_to_publish());
    assert_eq!(cleared.status, PlanStatus::Drafting);
}

#[test]
fn unrelated_trailing_json_does_not_shadow_plan_or_get_stripped() {
    let only_example = "Here is an example API response:\n\n```json\n{\"ok\": true}\n```";
    let parsed = parse_plan_turn_reply(only_example);
    assert!(parsed.document.is_none());
    assert!(parsed.sub_issues.is_none());
    assert!(
        parsed.prose.contains("\"ok\": true"),
        "unrelated example JSON must stay in prose"
    );

    let plan_then_example = "Plan updated.\n\n```json\n{\"summary\":\"Add auth\",\"approach\":\"JWT\"}\n```\n\nExample token:\n\n```json\n{\"sub\":\"123\"}\n```";
    let parsed2 = parse_plan_turn_reply(plan_then_example);
    assert_eq!(
        parsed2.document.as_ref().map(|d| d.summary.as_str()),
        Some("Add auth")
    );
    assert!(parsed2.prose.contains("\"sub\":\"123\""));
}

#[test]
fn delete_blocked_during_publish_and_active_run_transitions_are_guarded() {
    let mgr = PlanManager::new(None);
    let plan = mgr
        .create(CreatePlanInput {
            repo_path: "/tmp/demo".to_owned(),
            repo_name: "demo".to_owned(),
            title: "Guarded".to_owned(),
            goal: String::new(),
            labels: vec![],
            source_issue: None,
            agent: None,
            model: None,
        })
        .unwrap();
    let guard = mgr.reserve_publish(&plan.id).unwrap();
    assert!(mgr.delete(&plan.id).is_err());
    drop(guard);

    let token = mgr.next_launch_token();
    mgr.begin_run(BeginPlanRun {
        id: &plan.id,
        role: PlanTurnRole::Planner,
        run_id: token.clone(),
        prompt: "draft",
        agent: None,
        model: None,
    })
    .unwrap();
    // Wrong expected token must not clobber active run.
    let kept = mgr
        .clear_active_run_if(&plan.id, "pending:wrong", Some("err".to_owned()))
        .unwrap();
    assert_eq!(kept.active_run_id.as_deref(), Some(token.as_str()));

    // Atomic take_active_run returns and clears the active run id.
    let (stopped, prev) = mgr.take_active_run(&plan.id).unwrap();
    assert_eq!(prev.as_deref(), Some(token.as_str()));
    assert!(stopped.active_run_id.is_none());
}

#[test]
fn planning_judge_prompt_includes_linked_issue_team_memory_and_repo_files() {
    let mgr = PlanManager::new(None);
    let mut plan = mgr
        .create(CreatePlanInput {
            repo_path: "/tmp/demo".to_owned(),
            repo_name: "demo".to_owned(),
            title: "Orchestrator".to_owned(),
            goal: "Single orchestrator".to_owned(),
            labels: vec![],
            source_issue: Some(LinkedIssue {
                number: 42,
                title: "Fix lock ordering".to_owned(),
                url: "https://github.com/o/r/issues/42".to_owned(),
                role: Some("source".to_owned()),
            }),
            agent: None,
            model: None,
        })
        .unwrap();
    plan.document = Some(crate::lane::PlanDocument {
        summary: "Keep it simple".to_owned(),
        approach: "Single coordinator".to_owned(),
        steps: Vec::new(),
        invariants: Vec::new(),
        risks: Vec::new(),
        tests: Vec::new(),
    });
    let mem = crate::memory::HubMemoryHit {
        id: "mem_01TEST".to_owned(),
        kind: Some("decision".to_owned()),
        summary: "Never hold slot lock across disk I/O".to_owned(),
    };
    let judge_prompt = planning_judge_prompt(&plan, &[mem], &["src/run.rs".to_owned()]).unwrap();
    assert!(
        judge_prompt.contains("Linked GitHub Issue: #42 (Fix lock ordering)"),
        "{judge_prompt}"
    );
    assert!(
        judge_prompt.contains("Never hold slot lock across disk I/O"),
        "{judge_prompt}"
    );
    assert!(judge_prompt.contains("- `src/run.rs`"), "{judge_prompt}");
}
