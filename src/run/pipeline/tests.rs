use std::ffi::OsString;
use std::process::Command;

use super::*;
use crate::agents::Scanner;
use crate::effort::EffortChoice;
use crate::memory::Memory;
use crate::repo::Repo;
use crate::run::check::CheckState;
use crate::run::log::{Entry, InThread, Opening, Origin, Run};
use crate::run::{MAX_DIFF_FILES, Point, Signals};
use crate::testing::TempDir;

/// A pipeline `id` for `kind` #7 in `status`, with a stage of each of `stages`, the first
/// current, owned by this process.
fn sample(id: &str, kind: WorkKind, status: PipelineStatus, stages: &[StageKind]) -> PipelineRun {
    PipelineRun {
        id: id.to_owned(),
        lane: Lane::Hard,
        kind,
        number: 7,
        title: "Split the slot lock".to_owned(),
        body: "Runs wait on each other.".to_owned(),
        url: String::new(),
        labels: Vec::new(),
        base_branch: None,
        head_branch: None,
        head_oid: None,
        pr_diff: None,
        diff_left_out: None,
        human_gate: true,
        use_memory: false,
        status,
        current_stage: 0,
        stages: stages
            .iter()
            .enumerate()
            .map(|(index, &kind)| PipelineStageRecord {
                index,
                kind,
                label: format!("stage {index}"),
                tier: CapabilityTier::Standard,
                agent: "Fake".to_owned(),
                model: None,
                effort: EffortChoice::default(),
                effort_ran: crate::effort::EffortRan::default(),
                command: "fake".to_owned(),
                read_only: kind != StageKind::Implement,
                diverse: false,
                run_id: None,
                status: StageStatus::Pending,
                error: None,
                started_at: None,
                ended_at: None,
            })
            .collect(),
        plan: None,
        plan_edited: false,
        plan_by_engineer: false,
        plan_reply: None,
        plan_judge: None,
        accepted_proposals: Vec::new(),
        extra_instructions: None,
        ci_context: None,
        revision_feedback: None,
        revised_plan: None,
        evaluation: None,
        issue_words: None,
        talk: None,
        plan_read_to: None,
        findings: Vec::new(),
        memories: Vec::new(),
        implement_run_id: None,
        history_run_ids: Vec::new(),
        earlier_tries: Vec::new(),
        decision: None,
        pr_review_submitted: None,
        writable_pr: false,
        resolve_conflicts: false,
        conflict_base_oid: None,
        owner_pid: Some(std::process::id()),
        created_at: 1,
        pull_text: None,
        autopilot: None,
        autopilot_end: None,
        own_check: None,
        seen: None,
    }
}

/// The Hard Lane's issue stages.
const HARD: [StageKind; 6] = [
    StageKind::Plan,
    StageKind::PlanJudge,
    StageKind::Implement,
    StageKind::ReviewPropose,
    StageKind::ReviewPropose,
    StageKind::ReviewJudge,
];

/// A pipeline of the Hard Lane waiting at its Plan Gate: plan and judge done.
fn gated(id: &str) -> PipelineRun {
    let mut pipeline = sample(id, WorkKind::Issue, PipelineStatus::AwaitingGate, &HARD);
    pipeline.current_stage = 1;
    for (index, stage) in pipeline.stages.iter_mut().take(2).enumerate() {
        stage.status = StageStatus::Completed;
        stage.run_id = Some(format!("{id}-{index}"));
    }

    pipeline
}

#[test]
fn a_completed_stage_moves_on_past_a_judge_with_nothing_to_judge() {
    let stages = [
        StageKind::Implement,
        StageKind::ReviewPropose,
        StageKind::ReviewJudge,
    ];
    // The next stage is set running.
    let mut issue = sample("R1", WorkKind::Issue, PipelineStatus::Running, &stages);
    assert_eq!(issue.move_on(0), Step::Launch(1));
    assert_eq!(issue.current_stage, 1);
    assert_eq!(issue.stages[1].status, StageStatus::Running);

    // With no findings, the issue's judge, which fixes them, is skipped: the pipeline ends,
    // and not as one that only read.
    assert_eq!(issue.move_on(1), Step::Done { read_only: false });
    assert_eq!(issue.stages[2].status, StageStatus::Skipped);
    assert_eq!(issue.status, PipelineStatus::Completed);

    // A review's judge concludes it, findings or none, and every stage of it only reads.
    let review = [StageKind::ReviewPropose, StageKind::ReviewJudge];
    let mut pull = sample(
        "R2",
        WorkKind::PullRequest,
        PipelineStatus::Running,
        &review,
    );
    assert_eq!(pull.move_on(0), Step::Launch(1));
    assert_eq!(pull.stages[1].status, StageStatus::Running);
    assert_eq!(pull.move_on(1), Step::Done { read_only: true });

    // A writable pull request's stages are an issue's.
    let mut fix = sample(
        "R3",
        WorkKind::PullRequest,
        PipelineStatus::Running,
        &stages,
    );
    fix.writable_pr = true;
    assert_eq!(fix.move_on(1), Step::Done { read_only: false });
    assert_eq!(fix.stages[2].status, StageStatus::Skipped);
}

#[test]
fn a_stage_s_times_follow_its_status() {
    let mut pipeline = gated("R1");
    let times = |p: &PipelineRun, i: usize| (p.stages[i].started_at, p.stages[i].ended_at);

    pipeline.stages[0].status = StageStatus::Running;
    pipeline.stamp_stages(10);
    pipeline.stamp_stages(20);
    assert_eq!(times(&pipeline, 0), (Some(10), None), "its start is kept");
    assert_eq!(times(&pipeline, 1), (None, None));

    pipeline.stages[0].status = StageStatus::Completed;
    pipeline.stamp_stages(30);
    pipeline.stamp_stages(40);
    assert_eq!(times(&pipeline, 0), (Some(10), Some(30)), "its end is kept");

    pipeline.stages[0].status = StageStatus::Running;
    pipeline.stamp_stages(50);
    assert_eq!(
        times(&pipeline, 0),
        (Some(50), None),
        "a new try begins again"
    );

    pipeline.stages[0].status = StageStatus::Pending;
    pipeline.stamp_stages(60);
    assert_eq!(times(&pipeline, 0), (None, None));

    pipeline.stages[0].status = StageStatus::Completed;
    pipeline.stamp_stages(70);
    assert_eq!(
        times(&pipeline, 0),
        (None, None),
        "one with no start invents none"
    );

    // Postil died in this one at 80: it failed at a time nobody knows, and a retry a day later
    // is not a day old.
    pipeline.begin_stage(0);
    pipeline.stamp_stages(80);
    pipeline.stop("interrupted when Postil closed");
    pipeline.begin_stage(0);
    pipeline.stamp_stages(86_480);
    assert_eq!(times(&pipeline, 0), (Some(86_480), None));

    pipeline.stages[0].status = StageStatus::Completed;
    pipeline.stamp_stages(86_000);
    assert_eq!(
        times(&pipeline, 0),
        (Some(86_480), Some(86_480)),
        "a clock set back ends no stage before its start"
    );
}

/// A runner on a new repository in `dir`, with no home folder: every launch fails, as
/// no thread can be opened or made.
fn runner(dir: &TempDir) -> Arc<Runner> {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir.path())
        .args(["init", "--quiet"])
        .status()
        .unwrap();
    assert!(status.success());

    let scanner = Scanner::new(OsString::new);

    Runner::new(
        Arc::new(Repo::open(dir.path()).unwrap()),
        scanner.clone(),
        Memory::new(scanner),
        Signals::quiet(),
        None,
        None,
    )
}

/// Lets go of `held`, the owner lock of process `pid` for `file`, and waits until it reads
/// as gone: a child another test forks meanwhile holds a copy of the lock until it execs.
fn release(held: fs::File, file: &Path, pid: u32) {
    drop(held);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while other_owner_alive(file, pid) {
        assert!(
            std::time::Instant::now() < deadline,
            "the lock was never let go"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Settings with the custom agents `names` turned on, the first the default one, and Codex known
/// but off.
fn enabled(names: &[&str]) -> Settings {
    let custom: Vec<_> = names
        .iter()
        .map(|name| serde_json::json!({ "name": name, "command": format!("/new/{name}") }))
        .collect();
    let raw: crate::settings::RawSettings = serde_json::from_value(serde_json::json!({
        "enabledAgents": names,
        "agent": names.first().map(|name| serde_json::json!({ "name": name, "model": null })),
        "customAgents": custom,
    }))
    .unwrap();

    Settings::try_from(raw).unwrap()
}

fn insert(runner: &Runner, pipeline: PipelineRun) {
    lock(&runner.pipelines).insert(pipeline.id.clone(), pipeline);
}

fn reply(json: &str) -> String {
    format!("Done.\n\n```json\n{json}\n```\n")
}

const PLAN: &str = r#"{"summary":"Split it","steps":[{"path":"src/run.rs","change":"two locks"}]}"#;
const JUDGED: &str = r#"{"verdict":"approve","proposals":[
    {"id":"P1","title":"a","detail":"a","priority":"must"},
    {"id":"P2","title":"b","detail":"b","priority":"optional"},
    {"id":"P3","title":"c","detail":"c"}]}"#;

#[test]
fn a_plan_stage_keeps_its_reply_and_fails_on_a_reply_with_no_plan() {
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD);
    let outcome = apply_stage_output(&mut pipeline, 0, "R1", &reply(PLAN));
    assert_eq!(outcome, StageOutcome::Continue);
    assert_eq!(pipeline.plan.as_ref().unwrap().summary, "Split it");
    assert!(pipeline.plan_reply.as_deref().unwrap().contains("Split it"));

    let outcome = apply_stage_output(&mut pipeline, 0, "R1", "I could not plan this.");
    assert_eq!(outcome, StageOutcome::Failed);
    let agent = pipeline.stages[0].agent.clone();
    let says_who = |error: Option<&str>| {
        error.is_some_and(|why| why.starts_with(&format!("{agent} answered, but not in the form")))
    };
    assert!(says_who(pipeline.stages[0].error.as_deref()));
    assert_eq!(
        pipeline.plan_reply.as_deref(),
        Some("I could not plan this.")
    );

    // A judge's reply that is JSON with no verdict fails its stage the same way.
    let outcome = apply_stage_output(&mut pipeline, 1, "R2", &reply(PLAN));
    assert_eq!(outcome, StageOutcome::Failed);
    assert!(says_who(pipeline.stages[1].error.as_deref()));
}

#[test]
fn a_plan_judge_selects_all_but_optional_proposals_and_pauses_only_with_a_human_gate() {
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD);
    let outcome = apply_stage_output(&mut pipeline, 1, "R2", &reply(JUDGED));
    assert_eq!(outcome, StageOutcome::PauseAtGate);
    assert_eq!(pipeline.accepted_proposals, ["P1", "P3"]);

    let accepted: Vec<String> = pipeline
        .accepted_proposal_items()
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(accepted, ["P1", "P3"]);

    pipeline.human_gate = false;
    let outcome = apply_stage_output(&mut pipeline, 1, "R2", &reply(JUDGED));
    assert_eq!(outcome, StageOutcome::Continue);

    let outcome = apply_stage_output(&mut pipeline, 1, "R2", &reply(r#"{"verdict":"maybe"}"#));
    assert_eq!(outcome, StageOutcome::Failed);
    assert!(
        pipeline.stages[1]
            .error
            .as_deref()
            .unwrap()
            .contains("maybe")
    );
}

#[test]
fn an_implement_stage_records_its_run_as_the_implementation() {
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD);
    assert!(
        pipeline.accepted_proposal_items().is_empty(),
        "no judge yet"
    );

    let outcome = apply_stage_output(&mut pipeline, 2, "R3", "Changed it.");
    assert_eq!(outcome, StageOutcome::Continue);
    assert_eq!(pipeline.implement_run_id.as_deref(), Some("R3"));
}

#[test]
fn review_proposers_number_findings_across_stages_and_keep_only_known_memories() {
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD);
    pipeline.memories = vec![HubMemoryHit {
        id: "mem_1".to_owned(),
        summary: "Never hold a lock across git".to_owned(),
        kind: None,
    }];

    let first = r#"[{"path":"a.rs","line":3,"finding":"holds the lock","memory":"mem_1"}]"#;
    let second = r#"[{"finding":"no test","memory":"mem_unknown"},{"note":"no text"}]"#;

    assert_eq!(
        apply_stage_output(&mut pipeline, 3, "R4", &reply(first)),
        StageOutcome::Continue
    );
    assert_eq!(
        apply_stage_output(&mut pipeline, 4, "R5", &reply(second)),
        StageOutcome::Continue
    );

    let ids: Vec<&str> = pipeline.findings.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, ["F1", "F2"]);
    assert_eq!(pipeline.findings[0].memory.as_deref(), Some("mem_1"));
    assert_eq!(pipeline.findings[1].memory, None);

    let outcome = apply_stage_output(&mut pipeline, 4, "R6", "Nothing to say.");
    assert_eq!(outcome, StageOutcome::Failed);
    assert!(pipeline.stages[4].error.is_some());
    assert_eq!(pipeline.findings.len(), 2, "a failed proposer adds nothing");
}

#[test]
fn a_pr_judge_drops_rejected_findings_and_keeps_the_ones_it_did_not_judge() {
    let stages = [StageKind::ReviewPropose, StageKind::ReviewJudge];
    let found = r#"[{"finding":"one"},{"finding":"two"},{"finding":"three"}]"#;
    let verdicts = "- f1: accepted\n**F2**: rejected - fine\nF9: rejected\n";

    let mut pr = sample(
        "R1",
        WorkKind::PullRequest,
        PipelineStatus::Running,
        &stages,
    );
    apply_stage_output(&mut pr, 0, "R1", &reply(found));
    assert_eq!(
        apply_stage_output(&mut pr, 1, "R2", verdicts),
        StageOutcome::Continue
    );

    let kept: Vec<&str> = pr.findings.iter().map(|f| f.text.as_str()).collect();
    assert_eq!(kept, ["one", "three"]);

    // A judge that judged nothing readable drops nothing.
    apply_stage_output(&mut pr, 1, "R2", "Looks fine to me.");
    assert_eq!(pr.findings.len(), 2);

    // A judge that fixes, of an issue or of a writable PR, filters nothing.
    for (kind, writable) in [(WorkKind::Issue, false), (WorkKind::PullRequest, true)] {
        let mut fixer = sample("R1", kind, PipelineStatus::Running, &stages);
        fixer.writable_pr = writable;
        apply_stage_output(&mut fixer, 0, "R1", &reply(found));
        apply_stage_output(&mut fixer, 1, "R2", verdicts);

        let rulings: Vec<Option<Ruling>> = fixer
            .findings
            .iter()
            .map(|f| f.verdict.as_ref().map(|verdict| verdict.word))
            .collect();
        assert_eq!(
            rulings,
            [Some(Ruling::Accepted), Some(Ruling::Rejected), None],
            "{kind:?}"
        );
    }
}

/// Issue #80's judge got a prompt its agent cut short, saw no findings, and changed nothing;
/// its stage read as completed. A judge of an issue that judged none of its findings fails
/// the stage, which can then be retried; one that judged any of them completes it.
#[test]
fn an_issue_judge_that_judged_no_finding_fails_its_stage() {
    let stages = [StageKind::ReviewPropose, StageKind::ReviewJudge];
    let found = r#"[{"finding":"one"},{"finding":"two"}]"#;
    let judged = |answer: &str| {
        let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &stages);
        apply_stage_output(&mut pipeline, 0, "R1", &reply(found));

        let outcome = apply_stage_output(&mut pipeline, 1, "R2", answer);

        (outcome, pipeline.stages[1].error.clone())
    };

    let (outcome, error) = judged(
        "Blocked: the prompt was truncated, so no findings were delivered. I made no edits.",
    );
    assert_eq!(outcome, StageOutcome::Failed);

    let error = error.unwrap();
    assert!(
        error.starts_with("the judge gave no verdict on any of the 2 findings"),
        "{error}"
    );
    assert!(
        error.ends_with(
            "its reply begins: Blocked: the prompt was truncated, so no findings were \
             delivered. I made no edits."
        ),
        "{error}"
    );

    // One verdict is enough: the other may be worded in a way not read here. A table or a
    // dash is a verdict too.
    for answer in [
        "Fixed it.\n\n**F2**: accepted - renamed\nF1 was not worth it.",
        "| Finding | Verdict |\n|---|---|\n| F1 | Accepted |\n| F2 | Rejected |",
        "F1 — accepted, renamed it",
        "Finding F2: rejected, it is fine",
    ] {
        assert_eq!(judged(answer).0, StageOutcome::Continue, "{answer}");
    }

    // Another finding's id, or one that only starts with this one's, is no verdict on it.
    assert_eq!(
        judged("F12: accepted\nF3: rejected").0,
        StageOutcome::Failed
    );

    // With nothing to judge there is nothing to miss.
    let mut clean = sample("R1", WorkKind::Issue, PipelineStatus::Running, &stages);
    assert_eq!(
        apply_stage_output(&mut clean, 1, "R2", "Nothing to do."),
        StageOutcome::Continue
    );
}

#[test]
fn a_memory_block_names_each_hit_with_its_kind_or_as_context() {
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD);
    assert!(pipeline.memory_block().is_empty());
    pipeline.memories = vec![
        HubMemoryHit {
            id: "mem_1".to_owned(),
            summary: "Locks".to_owned(),
            kind: Some("gotcha".to_owned()),
        },
        HubMemoryHit {
            id: "mem_2".to_owned(),
            summary: "Tests".to_owned(),
            kind: None,
        },
    ];
    let block = pipeline.memory_block();
    assert!(block.contains("mem_1") && block.contains("mem_2"));
    assert!(
        block
            .as_str()
            .contains("mem_1 (gotcha): Locks\n\nmem_2 (context): Tests\n\n")
    );
    assert!(!block.as_str().contains("```"), "{}", block.as_str());
}

#[test]
fn a_saved_pipeline_reads_back_with_everything_it_holds() {
    let dir = TempDir::new("pipeline-round-trip");
    let file = dir.path().join("postil/pipelines.json");
    let mut pipeline = gated("R1");
    apply_stage_output(&mut pipeline, 0, "R1", &reply(PLAN));
    apply_stage_output(&mut pipeline, 1, "R2", &reply(JUDGED));
    apply_stage_output(
        &mut pipeline,
        3,
        "R4",
        &reply(r#"[{"finding":"x","fix":"y"}]"#),
    );
    pipeline.memories = vec![HubMemoryHit {
        id: "mem_1".to_owned(),
        summary: "s".to_owned(),
        kind: Some("decision".to_owned()),
    }];
    pipeline.history_run_ids = vec!["R0".to_owned()];
    pipeline.extra_instructions = Some("Keep it small.".to_owned());
    pipeline.ci_context = Some("```\n- ci / test: FAILURE\n```".to_owned());
    pipeline.pr_review_submitted = Some(PrSubmitted {
        requested: None,
        verdict: PrReviewVerdict::RequestChanges,
        comments_count: 2,
        submitted_at: 9,
    });
    let mut map = HashMap::from([(pipeline.id.clone(), pipeline.clone())]);
    save_pipelines(&file, &mut map);

    let loaded = &load_pipelines(&file)["R1"];
    assert_eq!(
        serde_json::to_value(loaded).unwrap(),
        serde_json::to_value(&pipeline).unwrap()
    );
}

#[test]
fn pipeline_diffs_sit_in_a_folder_beside_the_pipelines_file() {
    assert_eq!(
        pipeline_diff_file(Path::new("/g/postil/pipelines.json"), "R4"),
        Path::new("/g/postil/pipelines/R4.diff")
    );
    assert_eq!(
        pipeline_diff_file(Path::new(""), "R4"),
        Path::new("./pipelines/R4.diff")
    );
}

/// Writes `pipelines` as the pipelines file `file` holds.
fn write_file(file: &Path, pipelines: &[PipelineRun]) {
    let json = serde_json::json!({ "version": PIPELINES_VERSION, "pipelines": pipelines });
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, json.to_string()).unwrap();
}

/// A pipeline running its Implement stage, owned by process `pid`.
fn running(id: &str, pid: u32) -> PipelineRun {
    let mut pipeline = sample(id, WorkKind::Issue, PipelineStatus::Running, &HARD);
    pipeline.current_stage = 2;
    pipeline.stages[2].status = StageStatus::Running;
    pipeline.owner_pid = Some(pid);

    pipeline
}

#[test]
fn the_runs_of_a_pipeline_another_window_started_since_the_load_are_kept() {
    let dir = TempDir::new("pipeline-run-ids");
    let runner = runner(&dir);
    insert(&runner, gated("R1"));

    // Started in another window after this one loaded the file.
    let mut theirs = running("R5", std::process::id() + 3);
    theirs.stages[2].run_id = Some("R7".to_owned());
    write_file(&runner.repo.pipelines_file(), &[gated("R1"), theirs]);

    let ids = runner.pipeline_run_ids();
    for id in ["R1", "R1-0", "R1-1", "R5", "R7"] {
        assert!(ids.contains(id), "{id} in {ids:?}");
    }
}

#[test]
fn a_summary_reads_an_interrupted_pipeline_as_stopped_without_writing_the_file() {
    let dir = TempDir::new("pipeline-summary");
    let file = dir.path().join("postil/pipelines.json");
    assert!(read_pipelines_summary(&file).is_empty(), "no file");

    // An owner whose lock is free crashed: its pipeline is interrupted.
    let crashed = std::process::id() + 1;
    write_file(&file, &[running("R1", crashed)]);

    let before = fs::read_to_string(&file).unwrap();
    let summary = read_pipelines_summary(&file);
    assert_eq!(summary[0].status, PipelineStatus::Stopped);
    assert_eq!(summary[0].stages[2].status, StageStatus::Failed);
    assert_eq!(
        summary[0].stages[2].error.as_deref(),
        Some("interrupted when Postil closed")
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), before);

    fs::write(&file, "{ not json").unwrap();
    assert!(read_pipelines_summary(&file).is_empty());
}

#[test]
fn a_load_stops_interrupted_pipelines_on_disk_and_leaves_one_another_owner_runs() {
    let dir = TempDir::new("pipeline-load");
    let file = dir.path().join("postil/pipelines.json");
    let alive = std::process::id() + 2;
    let lock_path = owner_lock_file(&file, alive);
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();

    let held = fs::File::create(&lock_path).unwrap();
    held.try_lock().unwrap();

    let mut unowned = running("R3", 0);
    unowned.owner_pid = None;
    write_file(
        &file,
        &[
            running("R1", std::process::id()),
            running("R2", alive),
            unowned,
        ],
    );

    let loaded = load_pipelines(&file);
    assert_eq!(
        loaded["R1"].status,
        PipelineStatus::Stopped,
        "this process's, before"
    );
    assert_eq!(loaded["R2"].status, PipelineStatus::Running);
    assert_eq!(loaded["R3"].status, PipelineStatus::Stopped);

    let summary = read_pipelines_summary(&file);
    let status = |id: &str| summary.iter().find(|p| p.id == id).unwrap().status;
    assert_eq!(status("R1"), PipelineStatus::Stopped, "saved by the load");
    assert_eq!(status("R2"), PipelineStatus::Running);
    drop(held);
}

#[test]
fn a_save_keeps_the_pipelines_another_process_started_or_runs() {
    let dir = TempDir::new("pipeline-merge");
    let file = dir.path().join("postil/pipelines.json");
    let alive = std::process::id() + 3;
    let lock_path = owner_lock_file(&file, alive);
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();

    let held = fs::File::create(&lock_path).unwrap();
    held.try_lock().unwrap();

    // This process loaded R1 and R2; since then another started R3 and moved R2 on.
    let mut ours = HashMap::new();
    let mine = running("R1", std::process::id());
    let mut stale = running("R2", alive);
    stale.current_stage = 1;
    ours.insert("R1".to_owned(), mine.clone());
    ours.insert("R2".to_owned(), stale.clone());

    let mut moved_on = running("R2", alive);
    moved_on.current_stage = 3;

    let started = running("R3", alive);
    let mut theirs_r1 = running("R1", std::process::id());
    theirs_r1.current_stage = 0;
    write_file(&file, &[theirs_r1, moved_on, started]);

    save_pipelines(&file, &mut ours);

    let saved = read_pipelines_summary(&file);
    let stage = |id: &str| saved.iter().find(|p| p.id == id).unwrap().current_stage;

    assert_eq!(saved.len(), 3, "R3 is not dropped: {saved:?}");
    assert_eq!(
        stage("R1"),
        mine.current_stage,
        "this process's own copy wins"
    );
    assert_eq!(stage("R2"), 3, "the live owner's copy is not rolled back");
    assert_eq!(ours["R2"].current_stage, 3, "and is this map's from now on");

    // Once the other process is gone, a view of R2 taken before it moved R2 on (a map
    // not saved since), still active: the file's, as the owner left it, stays.
    ours.insert("R2".to_owned(), stale);
    release(held, &file, alive);
    save_pipelines(&file, &mut ours);

    let saved = read_pipelines_summary(&file);
    let stage = |id: &str| saved.iter().find(|p| p.id == id).unwrap().current_stage;
    assert_eq!(
        stage("R2"),
        3,
        "a stale view does not undo what its owner did"
    );
    assert_eq!(saved.len(), 3);

    // One this process ended itself (a discard, say) is written as it has it.
    ours.get_mut("R2").unwrap().status = PipelineStatus::Stopped;
    ours.get_mut("R2").unwrap().current_stage = 2;
    save_pipelines(&file, &mut ours);

    let saved = read_pipelines_summary(&file);
    let r2 = saved.iter().find(|p| p.id == "R2").unwrap();
    assert_eq!((r2.status, r2.current_stage), (PipelineStatus::Stopped, 2));

    // One this process owns that this map no longer holds may be another runner's of this
    // process (one closing as the next opens the repository): the save keeps it.
    let mut other_runner = ours.clone();

    ours.remove("R1");
    save_pipelines(&file, &mut ours);
    assert!(read_pipelines_summary(&file).iter().any(|p| p.id == "R1"));

    // Unless the save drops it, as a start that failed does: not put back, and another's
    // new one stays.
    save_pipelines_dropping(&file, &mut ours, &["R1"]);

    let saved = read_pipelines_summary(&file);
    assert!(!saved.iter().any(|p| p.id == "R1"), "{saved:?}");
    assert!(
        saved.iter().any(|p| p.id == "R3"),
        "another's new one stays"
    );

    // And the other runner's later save keeps one this map started meanwhile.
    let mut fresh = sample("R4", WorkKind::Issue, PipelineStatus::Running, &HARD);
    fresh.owner_pid = Some(std::process::id());
    ours.insert("R4".to_owned(), fresh);
    save_pipelines(&file, &mut ours);
    other_runner.remove("R1");
    save_pipelines(&file, &mut other_runner);
    assert!(read_pipelines_summary(&file).iter().any(|p| p.id == "R4"));
}

/// A pipeline another live window runs, finished there since this map was loaded, is
/// taken as finished here too once a save reads the file: not left running in this map's
/// checks until the project reopens. Its diff, not in the file, is kept.
#[test]
fn a_save_takes_in_what_another_window_made_of_its_pipelines() {
    let dir = TempDir::new("pipeline-adopt-theirs");
    let file = dir.path().join("postil/pipelines.json");
    let alive = std::process::id() + 6;
    let lock_path = owner_lock_file(&file, alive);
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();

    let held = fs::File::create(&lock_path).unwrap();
    held.try_lock().unwrap();

    let mut running = sample("R1", WorkKind::PullRequest, PipelineStatus::Running, &HARD);
    running.owner_pid = Some(alive);
    let mut done = running.clone();
    done.status = PipelineStatus::Completed;
    write_file(&file, &[done]);
    running.pr_diff = Some(Arc::from("diff --git a/x b/x\n"));
    let mut map = HashMap::from([("R1".to_owned(), running)]);

    save_pipelines(&file, &mut map);
    assert_eq!(map["R1"].status, PipelineStatus::Completed);
    assert_eq!(map["R1"].pr_diff.as_deref(), Some("diff --git a/x b/x\n"));
    assert_eq!(
        read_pipelines_summary(&file)[0].status,
        PipelineStatus::Completed
    );
    drop(held);
}

/// Another window's probe holds the owner lock only as it looks: a claim made meanwhile
/// asks again rather than give up and own pipelines with no lock to show for it.
#[test]
fn the_owner_lock_is_asked_for_again_while_a_probe_holds_it() {
    let dir = TempDir::new("pipeline-owner-probe");
    let file = dir.path().join("postil").join("pipelines.json");
    let path = owner_lock_file(&file, std::process::id());
    fs::create_dir_all(path.parent().unwrap()).unwrap();

    let probe = fs::File::create(&path).unwrap();
    probe.try_lock().unwrap();

    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let looking = std::thread::spawn(move || {
        ready_tx.send(()).unwrap();
        std::thread::sleep(OWNER_LOCK_RETRY);
        drop(probe);
    });

    ready_rx.recv().unwrap();

    let held = hold_owner_lock(&file);
    looking.join().unwrap();
    assert!(held.is_ok(), "taken once the probe let it go");
    drop(held);
    assert!(!path.exists());
}

/// An owner lock whose folder cannot be made (a file in its way here; too many files open,
/// or a full disk, elsewhere) may be had later: the start is refused, not run without it,
/// and the claim is asked for again next time.
#[test]
fn a_claim_whose_lock_cannot_be_opened_is_refused() {
    let dir = TempDir::new("pipeline-owner-io");
    let runner = runner(&dir);
    let owners = owner_lock_file(&runner.repo.pipelines_file(), 1);
    let owners = owners.parent().unwrap();
    fs::create_dir_all(owners.parent().unwrap()).unwrap();
    fs::write(owners, "a file where the folder goes").unwrap();
    assert_eq!(
        hold_owner_lock(&runner.repo.pipelines_file()).err(),
        Some(OwnerLockFailure::Io)
    );
    assert!(matches!(
        runner.claim_owner(),
        Err(Error::PipelineConflict(why)) if why.contains(".git/postil/owners")
    ));
    assert!(lock(&runner.owner).is_none(), "asked for again next time");
    fs::remove_file(owners).unwrap();
    assert_eq!(runner.claim_owner().unwrap(), std::process::id());
    assert!(lock(&runner.owner).is_some());
}

/// Two runners of one process on one repository (one closed but not yet dropped, and the
/// one opened after it) share the owner lock rather than find each other's in the way; a
/// lock that could not be taken is asked for again; and the lock goes with its last holder.
#[test]
fn runners_of_one_process_share_the_owner_lock_and_a_failed_claim_is_retried() {
    let dir = TempDir::new("pipeline-owner-shared");
    let first = runner(&dir);
    let file = first.repo.pipelines_file();
    let path = owner_lock_file(&file, std::process::id());
    let held = |runner: &Runner| lock(&runner.owner).clone();

    // Something else holds the lock file: the claim fails, and is not given up on.
    fs::create_dir_all(path.parent().unwrap()).unwrap();

    let blocker = fs::File::create(&path).unwrap();
    blocker.try_lock().unwrap();

    // Refused, rather than a pid stamped that other windows would read as gone.
    assert!(matches!(first.claim_owner(), Err(Error::PipelineOwnerBusy)));
    assert!(held(&first).is_none());
    drop(blocker);

    // A child another test forks meanwhile may hold the dropped lock until it execs, so
    // the claim is asked for again, as the runner itself does, until it is free.
    for _ in 0..100 {
        if first.claim_owner().is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    assert!(held(&first).is_some(), "asked for again once free");

    let second = Runner::new(
        Arc::clone(&first.repo),
        Scanner::new(OsString::new),
        Memory::new(Scanner::new(OsString::new)),
        Signals::quiet(),
        None,
        None,
    );
    second.claim_owner().unwrap();
    assert!(Arc::ptr_eq(&held(&first).unwrap(), &held(&second).unwrap()));
    drop(first);
    assert!(path.exists(), "the second runner still holds it");
    drop(second);
    assert!(!path.exists(), "gone with its last holder");
}

#[test]
fn a_pipeline_another_live_process_owns_is_acted_on_there_only() {
    let dir = TempDir::new("pipeline-held-elsewhere");
    let runner = runner(&dir);
    let file = runner.repo.pipelines_file();
    let alive = std::process::id() + 5;
    let lock_path = owner_lock_file(&file, alive);
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();

    let held = fs::File::create(&lock_path).unwrap();
    held.try_lock().unwrap();

    let mut gate = sample("R1", WorkKind::Issue, PipelineStatus::AwaitingGate, &HARD);
    gate.owner_pid = Some(alive);
    insert(&runner, gate);

    let mut failed = sample("R2", WorkKind::Issue, PipelineStatus::Failed, &HARD);
    failed.owner_pid = Some(alive);
    insert(&runner, failed);

    let mut review = sample(
        "R3",
        WorkKind::PullRequest,
        PipelineStatus::Completed,
        &HARD,
    );
    review.owner_pid = Some(alive);
    insert(&runner, review);

    let errors = [
        runner
            .approve_pipeline_gate(ApproveGateRequest {
                pipeline: "R1".to_owned(),
                accepted_proposals: Vec::new(),
                extra_instructions: None,
            })
            .unwrap_err(),
        runner
            .revise_pipeline_gate(&ReviseGateRequest {
                pipeline: "R1".to_owned(),
                feedback: "more".to_owned(),
            })
            .unwrap_err(),
        runner
            .retry_pipeline("R2", &enabled(&["Fake"]))
            .unwrap_err(),
        runner.discard_pipeline("R1").unwrap_err(),
        // Refused before anything goes to GitHub: that window keeps the review's record.
        runner
            .submit_pr_review(&SubmitPrReviewRequest {
                pipeline: Some("R3".to_owned()),
                number: 7,
                verdict: PrReviewVerdict::Comment,
                body: "Looks fine.".to_owned(),
                comments: Vec::new(),
                last_submitted_at: None,
            })
            .unwrap_err(),
    ];
    for error in errors {
        assert!(
            matches!(&error, Error::PipelineConflict(m) if m.contains("another Postil window")),
            "{error}"
        );
    }

    assert_eq!(
        runner.pipeline("R1").unwrap().status,
        PipelineStatus::AwaitingGate
    );
    drop(held);
}

#[test]
fn a_finished_pipeline_another_window_moved_on_is_not_put_back_by_a_stale_copy() {
    let dir = TempDir::new("pipeline-stale-finished");
    let file = dir.path().join("postil/pipelines.json");

    // Failed, its owner gone: both windows load it.
    let mut failed = running("R1", std::process::id() + 5);
    failed.status = PipelineStatus::Failed;
    write_file(&file, &[failed.clone(), gated("R2")]);

    let mut map = load_pipelines(&file);

    // The other window retried it, finished it, sent its review, and quit.
    let mut done = failed.clone();
    done.status = PipelineStatus::Completed;
    done.pr_review_submitted = Some(PrSubmitted {
        requested: None,
        verdict: github::PrReviewVerdict::Approve,
        comments_count: 0,
        submitted_at: 9,
    });
    write_file(&file, &[done, gated("R2")]);

    // This window saves a change of its own, to another pipeline.
    map.get_mut("R2").unwrap().status = PipelineStatus::Stopped;
    assert!(save_pipelines(&file, &mut map));

    let summary = read_pipelines_summary(&file);
    let r1 = summary.iter().find(|p| p.id == "R1").unwrap();
    assert_eq!(r1.status, PipelineStatus::Completed);
    assert!(r1.pr_review_submitted.is_some());
    assert_eq!(map["R1"].status, PipelineStatus::Completed);

    let r2 = summary.iter().find(|p| p.id == "R2").unwrap();
    assert_eq!(r2.status, PipelineStatus::Stopped, "its own change is kept");

    // A change this window makes to a copy the file still holds as it saw it is kept.
    map.get_mut("R1").unwrap().status = PipelineStatus::Stopped;
    assert!(save_pipelines(&file, &mut map));

    let summary = read_pipelines_summary(&file);
    let r1 = summary.iter().find(|p| p.id == "R1").unwrap();
    assert_eq!(r1.status, PipelineStatus::Stopped);
}

/// A pipeline between two stages holds no run, but its next stage starts in its thread
/// with no request: the thread is not ended, forgotten or evicted meanwhile.
#[test]
fn only_the_current_stage_of_a_running_pipeline_is_a_running_stage() {
    let dir = TempDir::new("pipeline-running-stage");
    let runner = runner(&dir);
    let staged = |id: &str, status| {
        let mut pipeline = sample(id, WorkKind::Issue, status, &HARD);
        pipeline.stages[0].run_id = Some(format!("{id}-stage"));
        pipeline
    };
    insert(&runner, staged("R1", PipelineStatus::Running));
    insert(&runner, staged("R2", PipelineStatus::Completed));
    assert!(runner.is_running_stage("R1", "R1-stage"));
    assert!(
        !runner.is_running_stage("R1", "R1-follow-up"),
        "an engineer's turn in the thread is no stage"
    );
    assert!(
        !runner.is_running_stage("R2", "R2-stage"),
        "a finished pipeline runs no stage"
    );
    assert!(!runner.is_running_stage("R3", "R3-stage"));
}

#[test]
fn a_running_pipeline_s_thread_counts_as_busy_between_its_stages() {
    let dir = TempDir::new("pipeline-thread-busy");
    let runner = runner(&dir);
    insert(
        &runner,
        sample("R1", WorkKind::Issue, PipelineStatus::Running, &HARD),
    );
    insert(
        &runner,
        sample("R2", WorkKind::Issue, PipelineStatus::AwaitingGate, &HARD),
    );
    assert!(runner.runs_pipeline_in("R1"));
    assert!(
        !runner.runs_pipeline_in("R2"),
        "a gate starts nothing unasked"
    );
    assert!(!runner.runs_pipeline_in("R3"));

    // What ending, forgetting and evicting a thread ask.
    assert!(runner.thread_busy("R1"));
    assert!(!runner.thread_busy("R2"));

    // And pull request work, which holds the thread's lock: the next stage would find it
    // held, and fail as if another window ran in the thread.
    assert!(matches!(
        runner.merge_pull_request("R1", crate::github::MergeMethod::Squash, false),
        Err(Error::TurnRunning)
    ));
}

/// Another window posted the review after this one read the file, and quit: posting from a
/// page that showed it unposted is refused, and one that showed that posting goes on.
#[test]
fn a_review_another_window_posted_since_the_page_showed_it_is_not_posted_again_unseen() {
    let dir = TempDir::new("pipeline-posted-elsewhere");
    let runner = runner(&dir);
    let file = runner.repo.pipelines_file();
    let mut review = sample("R1", WorkKind::PullRequest, PipelineStatus::Completed, &[]);
    review.owner_pid = Some(std::process::id() + 6);
    write_file(&file, std::slice::from_ref(&review));
    for (_, pipeline) in load_pipelines(&file) {
        insert(&runner, pipeline);
    }

    review.pr_review_submitted = Some(PrSubmitted {
        requested: None,
        verdict: github::PrReviewVerdict::Approve,
        comments_count: 0,
        submitted_at: 9,
    });
    write_file(&file, &[review]);

    let submit = |last_submitted_at| {
        runner.submit_pr_review(&SubmitPrReviewRequest {
            pipeline: Some("R1".to_owned()),
            number: 7,
            verdict: PrReviewVerdict::Comment,
            body: String::new(),
            comments: Vec::new(),
            last_submitted_at,
        })
    };
    let error = submit(None).unwrap_err();
    assert!(
        matches!(&error, Error::PipelineConflict(m) if m.contains("posted since this page")),
        "{error}"
    );

    // Shown posted, it may be posted again: it goes on as far as looking for gh.
    let error = submit(Some(9)).unwrap_err();
    assert!(matches!(error, Error::NoGh), "{error}");
}

/// Another window moved this window's stale copies on (approved the gate, retried the failure),
/// ran them and finished them, and quit: a gate action here reads the file's copy, refuses, and
/// writes nothing back.
#[test]
fn a_gate_action_on_a_stale_copy_checks_the_file_s_copy_first() {
    let dir = TempDir::new("pipeline-stale-gate");
    let runner = runner(&dir);
    let file = runner.repo.pipelines_file();
    let gone = std::process::id() + 6;
    let mut gate = gated("R1");
    gate.owner_pid = Some(gone);

    let mut failed = running("R2", gone);
    failed.status = PipelineStatus::Failed;
    write_file(&file, &[gate.clone(), failed.clone()]);
    for (_, pipeline) in load_pipelines(&file) {
        insert(&runner, pipeline);
    }

    let mut done = gate;
    done.status = PipelineStatus::Completed;

    let mut retried = failed;
    retried.status = PipelineStatus::Completed;
    write_file(&file, &[done, retried]);

    let errors = [
        runner
            .approve_pipeline_gate(ApproveGateRequest {
                pipeline: "R1".to_owned(),
                accepted_proposals: Vec::new(),
                extra_instructions: None,
            })
            .unwrap_err(),
        runner
            .revise_pipeline_gate(&ReviseGateRequest {
                pipeline: "R1".to_owned(),
                feedback: "more".to_owned(),
            })
            .unwrap_err(),
        runner
            .retry_pipeline("R2", &enabled(&["Fake"]))
            .unwrap_err(),
    ];
    for error in errors {
        assert!(matches!(error, Error::PipelineConflict(_)), "{error}");
    }

    // A discard of a finished pipeline drops its thread and keeps it finished.
    runner.discard_pipeline("R1").unwrap();
    for id in ["R1", "R2"] {
        let kept = runner.pipeline(id).unwrap();
        assert_eq!(kept.status, PipelineStatus::Completed);
        // Each its own copy from the file, not another's.
        assert_eq!(kept.id, id);
    }

    let saved = read_pipelines_summary(&file);
    assert!(saved.iter().all(|p| p.status == PipelineStatus::Completed));
}

#[test]
fn a_gate_another_live_process_holds_is_not_discarded_from_here() {
    let dir = TempDir::new("pipeline-discard-elsewhere");
    let file = dir.path().join("postil/pipelines.json");
    let alive = std::process::id() + 4;
    let lock_path = owner_lock_file(&file, alive);
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();

    let held = fs::File::create(&lock_path).unwrap();
    held.try_lock().unwrap();

    let mut gate = sample("R1", WorkKind::Issue, PipelineStatus::AwaitingGate, &HARD);
    gate.owner_pid = Some(alive);
    write_file(&file, &[gate]);

    let error = discard_persisted_gate(&file, "R1").unwrap_err();
    assert!(
        matches!(&error, Error::PipelineConflict(m) if m.contains("another Postil window")),
        "{error}"
    );
    assert_eq!(
        read_pipelines_summary(&file)[0].status,
        PipelineStatus::AwaitingGate
    );

    // Once that process is gone, the gate is this one's to discard.
    release(held, &file, alive);
    discard_persisted_gate(&file, "R1").unwrap();
    assert_eq!(
        read_pipelines_summary(&file)[0].status,
        PipelineStatus::Stopped
    );
}

#[test]
fn a_save_keeps_every_active_pipeline_and_the_newest_finished_ones() {
    let dir = TempDir::new("pipeline-retention");
    let file = dir.path().join("postil/pipelines.json");
    let mut map = HashMap::new();
    let total = MAX_FINISHED_PIPELINES + 2;
    for n in 0..total {
        let id = format!("R{n}");
        let mut done = sample(&id, WorkKind::PullRequest, PipelineStatus::Completed, &[]);
        done.created_at = 100 + n as u64;
        done.pr_diff = Some(Arc::from("diff --git a/x b/x\n"));
        done.pr_review_submitted = Some(PrSubmitted {
            requested: None,
            verdict: PrReviewVerdict::Comment,
            comments_count: 0,
            submitted_at: 1,
        });
        map.insert(id, done);
    }

    // The oldest of all, but active: kept whatever its age.
    let mut gate = sample("R999", WorkKind::Issue, PipelineStatus::AwaitingGate, &HARD);
    gate.created_at = 1;
    map.insert("R999".to_owned(), gate);

    save_pipelines(&file, &mut map);

    let saved = read_pipelines_summary(&file);
    assert_eq!(saved.len(), MAX_FINISHED_PIPELINES + 1);
    assert!(saved.iter().any(|p| p.id == "R999"));
    for gone in ["R0", "R1"] {
        assert!(
            saved.iter().all(|p| p.id != gone),
            "{gone} is the oldest finished"
        );
        assert!(
            !pipeline_diff_file(&file, gone).exists(),
            "{gone}'s diff goes too"
        );
    }

    assert!(pipeline_diff_file(&file, "R2").exists());

    // Dropped from memory too, so no later save writes their diffs to remove them again.
    assert!(!map.contains_key("R0") && !map.contains_key("R1"));
    assert_eq!(map.len(), MAX_FINISHED_PIPELINES + 1);
}

/// Each pull request's newest review not yet posted is kept beside the cap, however old:
/// its findings would go unread. An older one of the same pull request is not.
#[test]
fn a_save_keeps_each_pull_request_s_newest_review_not_yet_posted() {
    let dir = TempDir::new("pipeline-retention-unposted");
    let file = dir.path().join("postil/pipelines.json");
    let mut map = HashMap::new();
    let review = |id: &str, number: u64, created_at: u64, posted: bool| {
        let mut done = sample(id, WorkKind::PullRequest, PipelineStatus::Completed, &[]);
        done.number = number;
        done.created_at = created_at;
        done.pr_review_submitted = posted.then_some(PrSubmitted {
            requested: None,
            verdict: PrReviewVerdict::Comment,
            comments_count: 0,
            submitted_at: 1,
        });

        done
    };
    // The oldest: PR #40's review, unposted, and an older one of PR #41 under a newer.
    map.insert("U40".to_owned(), review("U40", 40, 1, false));
    map.insert("U41-old".to_owned(), review("U41-old", 41, 2, false));
    map.insert("U41".to_owned(), review("U41", 41, 3, false));
    for n in 0..MAX_FINISHED_PIPELINES {
        let id = format!("P{n}");
        map.insert(
            id.clone(),
            review(&id, 1000 + n as u64, 100 + n as u64, true),
        );
    }

    save_pipelines(&file, &mut map);

    let saved: HashSet<String> = read_pipelines_summary(&file)
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert!(saved.contains("U40") && saved.contains("U41"), "kept");
    assert!(!saved.contains("U41-old"), "superseded, and past the cap");
    assert_eq!(saved.len(), MAX_FINISHED_PIPELINES + 2);
}

/// A version 1 file, whose decisions hold their options as strings, is read as it is and
/// saved as the version this build writes, its options then objects; an older Postil, which
/// reads only version 1, refuses that file rather than reading it as broken.
#[test]
fn a_version_1_file_with_string_options_is_read_and_saved_as_version_2() {
    let dir = TempDir::new("pipeline-v1");
    let file = dir.path().join("postil/pipelines.json");
    let mut asked = sample("R1", WorkKind::Issue, PipelineStatus::NeedsDecision, &HARD);
    asked.decision = Some(crate::lane::DecisionRequest {
        reason: "Pick".to_owned(),
        questions: Vec::new(),
        options: Vec::new(),
    });
    let mut json = serde_json::json!({ "version": 1, "pipelines": [asked] });
    json["pipelines"][0]["decision"]["options"] = serde_json::json!(["400", "422"]);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, json.to_string()).unwrap();

    let read = read_pipelines_summary(&file);
    assert_eq!(read.len(), 1);

    let options: Vec<&str> = read[0]
        .decision
        .as_ref()
        .unwrap()
        .options
        .iter()
        .map(|o| o.option.as_str())
        .collect();
    assert_eq!(options, vec!["400", "422"]);

    let mut map = load_pipelines(&file);
    assert_eq!(
        map.len(),
        1,
        "a version 1 file is read, not left as unreadable"
    );
    save_pipelines(&file, &mut map);

    let saved: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["version"], PIPELINES_VERSION, "{saved}");
    assert_eq!(
        saved["pipelines"][0]["decision"]["options"],
        serde_json::json!([{"option": "400"}, {"option": "422"}]),
        "{saved}"
    );
    const { assert!(PIPELINES_VERSION > 1) };
    assert!(matches!(
        crate::files::load_versioned::<serde_json::Value>(&file, 1),
        Stored::Newer
    ));
}

#[test]
fn a_file_from_a_newer_postil_is_neither_read_nor_written_over() {
    let dir = TempDir::new("pipeline-newer");
    let file = dir.path().join("postil/pipelines.json");
    fs::create_dir_all(file.parent().unwrap()).unwrap();

    let newer = format!(
        "{{\"version\": {}, \"pipelines\": [], \"more\": 1}}",
        PIPELINES_VERSION + 1
    );
    fs::write(&file, &newer).unwrap();
    assert!(load_pipelines(&file).is_empty());
    assert!(read_pipelines_summary(&file).is_empty());

    let mut map = HashMap::from([("R1".to_owned(), gated("R1"))]);
    save_pipelines(&file, &mut map);
    assert_eq!(fs::read_to_string(&file).unwrap(), newer);

    let error = discard_persisted_gate(&file, "R1").unwrap_err();
    assert!(
        matches!(&error, Error::PipelineConflict(why) if why.contains("newer Postil")),
        "{error}"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), newer);
}

#[test]
fn discarding_a_persisted_gate_stops_it_and_refuses_any_other_pipeline() {
    let dir = TempDir::new("pipeline-discard");
    let file = dir.path().join("postil/pipelines.json");
    let mut done = gated("R2");
    done.status = PipelineStatus::Completed;
    write_file(&file, &[gated("R1"), done]);

    discard_persisted_gate(&file, "R1").unwrap();

    let summary = read_pipelines_summary(&file);
    let r1 = summary.iter().find(|p| p.id == "R1").unwrap();
    assert_eq!(r1.status, PipelineStatus::Stopped);
    for id in ["R1", "R2", "R9"] {
        let error = discard_persisted_gate(&file, id).unwrap_err();
        assert!(
            matches!(
                error,
                Error::PipelineConflict(_) | Error::NoSuchPipeline { .. }
            ),
            "{id}: {error}"
        );
    }
}

#[test]
fn gate_and_retry_requests_for_a_missing_or_misplaced_pipeline_are_refused() {
    let dir = TempDir::new("pipeline-refusals");
    let runner = runner(&dir);
    insert(&runner, running("R1", std::process::id()));

    let mut empty = gated("R2");
    empty.stages.clear();
    insert(&runner, empty);

    let mut empty_failed = gated("R3");
    empty_failed.stages.clear();
    empty_failed.status = PipelineStatus::Failed;
    insert(&runner, empty_failed);

    let approve = |id: &str| ApproveGateRequest {
        pipeline: id.to_owned(),
        accepted_proposals: Vec::new(),
        extra_instructions: None,
    };

    let revise = |id: &str, feedback: &str| ReviseGateRequest {
        pipeline: id.to_owned(),
        feedback: feedback.to_owned(),
    };
    let errors = [
        runner.approve_pipeline_gate(approve("R9")).unwrap_err(),
        runner.approve_pipeline_gate(approve("R1")).unwrap_err(),
        runner.approve_pipeline_gate(approve("R2")).unwrap_err(),
        runner
            .revise_pipeline_gate(&revise("R2", "  "))
            .unwrap_err(),
        runner
            .revise_pipeline_gate(&revise("R9", "more"))
            .unwrap_err(),
        runner
            .revise_pipeline_gate(&revise("R1", "more"))
            .unwrap_err(),
        runner
            .revise_pipeline_gate(&revise("R2", "more"))
            .unwrap_err(),
        runner
            .retry_pipeline("R9", &enabled(&["Fake"]))
            .unwrap_err(),
        runner
            .retry_pipeline("R1", &enabled(&["Fake"]))
            .unwrap_err(),
        runner
            .retry_pipeline("R3", &enabled(&["Fake"]))
            .unwrap_err(),
    ];
    for error in errors {
        let unknown = error.to_string().contains("\"R9\"");
        if unknown {
            assert!(matches!(error, Error::NoSuchPipeline { .. }), "{error}");
        } else {
            assert!(
                matches!(
                    error,
                    Error::BadRequest(_) | Error::PipelineConflict(_) | Error::PipelineActive(_)
                ),
                "{error}"
            );
        }
    }

    assert_eq!(
        runner.pipeline("R1").unwrap().status,
        PipelineStatus::Running
    );
    assert_eq!(
        runner.pipeline("R2").unwrap().status,
        PipelineStatus::AwaitingGate
    );
}

#[test]
fn approving_a_gate_with_no_stage_after_it_completes_the_pipeline() {
    let dir = TempDir::new("pipeline-approve-last");
    let runner = runner(&dir);
    let mut pipeline = gated("R1");
    pipeline.stages.truncate(2);
    insert(&runner, pipeline);

    let approved = runner
        .approve_pipeline_gate(ApproveGateRequest {
            pipeline: "R1".to_owned(),
            accepted_proposals: vec!["P1".to_owned()],
            extra_instructions: Some("small".to_owned()),
        })
        .unwrap();
    assert_eq!(approved.status, PipelineStatus::Completed);
    assert_eq!(approved.accepted_proposals, ["P1"]);

    let saved = read_pipelines_summary(&runner.repo.pipelines_file());
    assert_eq!(saved[0].status, PipelineStatus::Completed);
}

#[test]
fn a_gate_or_failure_whose_next_stage_cannot_start_is_put_back_as_it_was() {
    let dir = TempDir::new("pipeline-put-back");
    let runner = runner(&dir);
    insert(&runner, gated("R1"));

    let mut failed = running("R2", std::process::id());
    failed.status = PipelineStatus::Failed;
    failed.stages[2].status = StageStatus::Failed;
    failed.stages[2].run_id = Some("R3".to_owned());
    failed.stages[2].error = Some("stage did not complete cleanly".to_owned());
    insert(&runner, failed);

    let before = |id: &str| serde_json::to_value(runner.pipeline(id).unwrap()).unwrap();
    let (gate, retried) = (before("R1"), before("R2"));

    // No home folder: the thread cannot be opened, so no stage starts.
    runner
        .approve_pipeline_gate(ApproveGateRequest {
            pipeline: "R1".to_owned(),
            accepted_proposals: Vec::new(),
            extra_instructions: Some("x".to_owned()),
        })
        .unwrap_err();
    assert_eq!(before("R1"), gate);
    runner
        .revise_pipeline_gate(&ReviseGateRequest {
            pipeline: "R1".to_owned(),
            feedback: "Smaller steps.".to_owned(),
        })
        .unwrap_err();
    assert_eq!(before("R1"), gate);
    runner
        .retry_pipeline("R2", &enabled(&["Fake"]))
        .unwrap_err();
    assert_eq!(before("R2"), retried);

    let saved = read_pipelines_summary(&runner.repo.pipelines_file());
    let status = |id: &str| saved.iter().find(|p| p.id == id).unwrap().status;
    assert_eq!(status("R1"), PipelineStatus::AwaitingGate);
    assert_eq!(status("R2"), PipelineStatus::Failed);
}

#[test]
fn a_stop_while_a_stage_launches_outlasts_the_launch_failing() {
    let dir = TempDir::new("pipeline-stop-race");
    let runner = runner(&dir);

    // The engineer approved the gate, which moved the pipeline to stage 2, then stopped it
    // before that stage's run was recorded.
    let prior = gated("R1");
    let mut stopped = prior.clone();
    stopped.current_stage = 2;
    stopped.status = PipelineStatus::Stopped;
    stopped.stages[2].status = StageStatus::Failed;
    stopped.stages[2].error = Some("stopped by engineer".to_owned());
    insert(&runner, stopped);

    let error = runner
        .launch_next_pipeline_stage("R1", 2, None)
        .unwrap_err();
    assert!(error.to_string().contains("was stopped"), "{error}");
    runner.undo_failed_launch(prior.clone(), 2);
    runner.fail_unstarted_stage("R1", 2, error_chain(&error));
    let after = runner.pipeline("R1").unwrap();
    assert_eq!(after.status, PipelineStatus::Stopped);
    assert_eq!(
        after.stages[2].error.as_deref(),
        Some("stopped by engineer")
    );

    // Still waiting for that stage, with no run: the launch's failure is the latest word.
    let mut waiting = prior.clone();
    waiting.current_stage = 2;
    waiting.status = PipelineStatus::Running;
    insert(&runner, waiting.clone());
    runner.fail_unstarted_stage("R1", 2, error_chain(&Error::NoCommit));
    let failed = runner.pipeline("R1").unwrap();
    assert_eq!(failed.status, PipelineStatus::Failed);
    assert_eq!(failed.stages[2].status, StageStatus::Failed);
    insert(&runner, waiting.clone());
    runner.undo_failed_launch(prior.clone(), 2);
    assert_eq!(
        runner.pipeline("R1").unwrap().status,
        PipelineStatus::AwaitingGate
    );

    // A run recorded for the stage is not undone.
    waiting.stages[2].run_id = Some("R5".to_owned());
    insert(&runner, waiting);
    runner.undo_failed_launch(prior, 2);
    assert_eq!(
        runner.pipeline("R1").unwrap().status,
        PipelineStatus::Running
    );

    // A pipeline gone meanwhile is left gone.
    runner.undo_failed_launch(gated("R9"), 2);
    runner.fail_unstarted_stage("R9", 2, error_chain(&Error::NoCommit));
    assert!(runner.pipeline("R9").is_none());

    let error = runner
        .launch_next_pipeline_stage("R9", 0, None)
        .unwrap_err();
    assert!(matches!(error, Error::NoSuchPipeline { .. }), "{error}");
}

#[test]
fn retry_is_refused_while_another_pipeline_holds_the_same_issue() {
    let dir = TempDir::new("pipeline-retry-held");
    let runner = runner(&dir);
    let mut old = running("R1", std::process::id());
    old.status = PipelineStatus::Failed;
    insert(&runner, old);
    insert(&runner, gated("R5"));

    let error = runner
        .retry_pipeline("R1", &enabled(&["Fake"]))
        .unwrap_err();
    assert!(error.to_string().contains("R5"), "{error}");

    // One for the same number of the other kind holds nothing; one starting does.
    lock(&runner.pipelines).get_mut("R5").unwrap().kind = WorkKind::PullRequest;
    lock(&runner.starting_pipelines).insert((WorkKind::Issue, 7));

    let error = runner
        .retry_pipeline("R1", &enabled(&["Fake"]))
        .unwrap_err();
    assert!(error.to_string().contains("already starting"), "{error}");
    assert_eq!(
        runner.pipeline("R1").unwrap().status,
        PipelineStatus::Failed
    );
}

#[test]
fn a_pipeline_another_window_started_for_the_issue_refuses_a_retry_here() {
    let dir = TempDir::new("pipeline-retry-file");
    let runner = runner(&dir);
    let mut old = running("R1", std::process::id());
    old.status = PipelineStatus::Failed;
    old.owner_pid = None;
    insert(&runner, old.clone());

    // Another window, still open, started R5 for the same issue after this one loaded.
    let alive = std::process::id() + 6;
    let lock_path = owner_lock_file(&runner.repo.pipelines_file(), alive);
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();

    let held = fs::File::create(&lock_path).unwrap();
    held.try_lock().unwrap();
    write_file(&runner.repo.pipelines_file(), &[old, running("R5", alive)]);

    let error = runner
        .retry_pipeline("R1", &enabled(&["Fake"]))
        .unwrap_err();
    assert!(
        matches!(&error, Error::PipelineActive(why) if why.contains("R5")),
        "{error}"
    );
    release(held, &runner.repo.pipelines_file(), alive);
}

#[test]
fn a_pipeline_whose_thread_ended_is_not_retried() {
    for (state, word) in [
        (crate::thread::State::Discarded, "discarded"),
        (crate::thread::State::Applied, "applied"),
    ] {
        let dir = TempDir::new("pipeline-retry-ended");
        let runner = runner(&dir);

        // Discarded at its Plan Gate: stopped, its thread discarded.
        let mut old = running("R1", std::process::id());
        old.status = PipelineStatus::Stopped;
        old.owner_pid = None;
        insert(&runner, old);
        seed_test_thread(&runner.repo, &dir.path().join("wt"), "R1", state, false);

        let error = runner
            .retry_pipeline("R1", &enabled(&["Fake"]))
            .unwrap_err();
        assert!(
            matches!(&error, Error::PipelineConflict(why)
                if why.contains(word) && why.contains("new lane") && why.contains("#7")),
            "{error}"
        );
        assert_eq!(
            runner.pipeline("R1").unwrap().status,
            PipelineStatus::Stopped
        );
    }
}

/// A build that failed or was stopped left work made from the plan, also once a retry set its run
/// aside; one stopped before its implementer started left none.
#[test]
fn a_plan_is_edited_only_until_an_implementer_started_on_it() {
    let doc: PlanDocument = serde_json::from_str(r#"{"summary":"Split it"}"#).unwrap();
    let other: PlanDocument = serde_json::from_str(r#"{"summary":"Leave it"}"#).unwrap();
    let dir = TempDir::new("pipeline-edit-plan");
    let runner = runner(&dir);

    let mut failed = gated("R1");
    failed.status = PipelineStatus::Failed;
    failed.current_stage = 2;
    failed.plan = Some(doc.clone());
    failed.stages[2].status = StageStatus::Failed;
    let mut building = failed.clone();
    building.id = "R2".to_owned();
    building.stages[2].run_id = Some("R3".to_owned());
    let mut tried = building.clone();
    tried.id = "R4".to_owned();
    tried.set_aside_run(2, true);
    for pipeline in [failed, building, tried] {
        insert(&runner, pipeline);
    }

    let edit = |id: &str| {
        runner.edit_pipeline_plan(EditPlanRequest {
            pipeline: id.to_owned(),
            was: doc.clone(),
            plan: other.clone(),
        })
    };
    assert_eq!(edit("R1").unwrap().plan.as_ref(), Some(&other));
    for id in ["R2", "R4"] {
        let error = edit(id).unwrap_err();
        assert!(error.to_string().contains("already began"), "{error}");
        assert_eq!(runner.pipeline(id).unwrap().plan.as_ref(), Some(&doc));
    }
}

/// It would stand beside the other at a gate: two pipelines at work on one issue.
#[test]
fn a_judge_is_not_skipped_while_another_pipeline_holds_the_issue() {
    let dir = TempDir::new("pipeline-skip-held");
    let runner = runner(&dir);
    let mut old = gated("R1");
    old.status = PipelineStatus::Failed;
    old.stages[1].status = StageStatus::Failed;
    old.plan = serde_json::from_str(r#"{"summary":"Split it"}"#).unwrap();
    insert(&runner, old);
    insert(&runner, gated("R5"));

    let error = runner
        .skip_plan_judge("R1", &enabled(&["Fake"]))
        .unwrap_err();
    assert!(
        matches!(&error, Error::PipelineActive(why) if why.contains("R5")),
        "{error}"
    );
    assert_eq!(
        runner.pipeline("R1").unwrap().status,
        PipelineStatus::Failed
    );
}

/// A lane that failed at its build has a plan too, and its judge is done: only one that ended at
/// the judge goes back to the gate. Its run is told as failed only when it did fail.
#[test]
fn only_a_lane_that_ended_at_its_judge_skips_it() {
    let dir = TempDir::new("pipeline-skip-where");
    let runner = runner(&dir);
    let ended = |id: &str, number, status, at: usize| {
        let mut pipeline = gated(id);
        pipeline.number = number;
        pipeline.status = status;
        pipeline.current_stage = at;
        pipeline.stages[at].status = StageStatus::Failed;
        pipeline.stages[at].error = Some("sign in".to_owned());
        pipeline.plan = serde_json::from_str(r#"{"summary":"Split it"}"#).unwrap();
        insert(&runner, pipeline);
    };
    ended("R1", 1, PipelineStatus::Failed, 2);
    ended("R2", 2, PipelineStatus::Failed, 1);
    ended("R3", 3, PipelineStatus::Stopped, 1);

    let settings = enabled(&["Fake"]);
    let error = runner.skip_plan_judge("R1", &settings).unwrap_err();
    assert!(
        error.to_string().contains("did not end at the judge"),
        "{error}"
    );
    assert_eq!(
        runner.pipeline("R1").unwrap().status,
        PipelineStatus::Failed
    );

    for (id, why) in [("R2", Some("sign in")), ("R3", None)] {
        let waiting = runner.skip_plan_judge(id, &settings).unwrap();
        assert_eq!(waiting.earlier_tries[0].error.as_deref(), why, "{id}");
    }
}

/// The judge's agent is turned off as it cannot sign in, and the stages after it had it too.
#[test]
fn a_judge_skipped_leaves_the_stages_after_it_to_agents_that_are_turned_on() {
    let dir = TempDir::new("pipeline-skip-staff");
    let runner = runner(&dir);
    let mut failed = gated("R1");
    failed.status = PipelineStatus::Failed;
    failed.stages[1].status = StageStatus::Failed;
    failed.plan = serde_json::from_str(r#"{"summary":"Split it"}"#).unwrap();
    insert(&runner, failed);

    let waiting = runner.skip_plan_judge("R1", &enabled(&["Other"])).unwrap();
    let agents: Vec<_> = waiting.stages.iter().map(|s| s.agent.as_str()).collect();
    assert_eq!(agents, ["Fake", "Fake", "Other", "Other", "Other", "Other"]);
}

/// In a lane with no gate, a retry gives the implementer the plan as the engineer wrote it. Read
/// by its judge again, it is still theirs; another planner's is not.
#[test]
fn a_plan_the_engineer_edited_is_told_as_theirs_until_another_is_made() {
    let dir = TempDir::new("pipeline-edit-standing");
    let runner = runner(&dir);
    let doc: PlanDocument = serde_json::from_str(r#"{"summary":"Split it"}"#).unwrap();
    let mut failed = gated("R1");
    failed.human_gate = false;
    failed.status = PipelineStatus::Failed;
    failed.plan = Some(doc.clone());
    insert(&runner, failed);

    let mut plan = doc.clone();
    plan.summary = "Split it in three".to_owned();
    let mut edited = runner
        .edit_pipeline_plan(EditPlanRequest {
            pipeline: "R1".to_owned(),
            was: doc,
            plan,
        })
        .unwrap();
    let settled = |pipeline: &PipelineRun| {
        runner
            .build_stage_prompt(pipeline, 2, None)
            .contains("the engineer has settled what it covers")
    };
    assert!(settled(&edited));

    let judged = reply(r#"{"verdict":"approve"}"#);
    apply_stage_output(&mut edited, 1, "R2", &judged);
    assert!(settled(&edited) && !edited.plan_edited);

    let planned = reply(r#"{"summary":"Leave it","approach":"As it is"}"#);
    apply_stage_output(&mut edited, 0, "R3", &planned);
    assert!(!settled(&edited));
}

#[test]
fn a_run_set_aside_for_another_try_keeps_its_stage_and_failure() {
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Failed, &HARD);
    pipeline.stages[0].run_id = Some("R1".to_owned());
    pipeline.stages[0].status = StageStatus::Completed;
    pipeline.stages[1].run_id = Some("R2".to_owned());
    pipeline.stages[1].status = StageStatus::Failed;
    pipeline.stages[1].error = Some("no verdict".to_owned());

    pipeline.set_aside_run(1, true);
    pipeline.set_aside_run(0, true);

    // Nothing to set aside: a stage with no run, and one past the last.
    pipeline.set_aside_run(2, true);
    pipeline.set_aside_run(99, true);

    assert_eq!(pipeline.history_run_ids, ["R2", "R1"]);
    assert_eq!(
        pipeline.earlier_tries,
        [
            EarlierTry {
                run_id: "R2".to_owned(),
                stage: 1,
                error: Some("no verdict".to_owned()),
            },
            EarlierTry {
                run_id: "R1".to_owned(),
                stage: 0,
                error: None,
            },
        ]
    );
    assert!(pipeline.stages.iter().all(|stage| stage.run_id.is_none()));

    // Kept in the file, and read back from it; a record of before reads as none.
    let json = serde_json::to_value(&pipeline).unwrap();
    assert_eq!(json["earlierTries"][0]["error"], "no verdict");
    assert!(json["earlierTries"][1].get("error").is_none());

    let mut old = json;
    old.as_object_mut().unwrap().remove("earlierTries");
    let read: PipelineRun = serde_json::from_value(old).unwrap();
    assert_eq!(read.earlier_tries, []);

    // A stage the engineer stopped is marked failed with why, but did not fail.
    let mut stopped = sample("R5", WorkKind::Issue, PipelineStatus::Running, &HARD);
    stopped.stages[0].run_id = Some("R5".to_owned());
    stopped.stages[0].status = StageStatus::Running;
    stopped.stop("stopped by the engineer");
    stopped.set_aside_run(0, false);
    assert_eq!(stopped.earlier_tries[0].error, None);
}

#[test]
fn a_retry_gives_the_stages_still_to_run_to_agents_that_are_turned_on() {
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Failed, &HARD);
    for stage in &mut pipeline.stages {
        stage.agent = "Codex".to_owned();
        stage.model = Some("o3-pro".to_owned());
        stage.command = "codex".to_owned();
    }
    pipeline.stages[0].status = StageStatus::Completed;
    pipeline.stages[1].status = StageStatus::Completed;
    pipeline.stages[2].status = StageStatus::Failed;
    pipeline.stages[3].agent = "Second".to_owned();
    pipeline.stages[3].model = None;
    pipeline.stages[3].command = "/old/Second".to_owned();

    let settings = enabled(&["Second", "First"]);
    let staffed = pipeline.restaff(2, &settings, &[], &|_| true).unwrap();

    // What completed keeps who did it.
    assert!(staffed[..2].iter().all(|stage| stage.agent == "Codex"));

    // Codex is off: another takes its place, without its model, and not the one that checks it,
    // though that is the default agent.
    assert_eq!(staffed[2].agent, "First");
    assert_eq!(staffed[2].model, None);
    assert_eq!(staffed[2].command, "/new/First");

    // One still on stays, started as the settings say now.
    assert_eq!(staffed[3].agent, "Second");
    assert_eq!(staffed[3].command, "/new/Second");
    assert!(staffed[3].diverse);
    assert!(staffed[4..].iter().all(|stage| stage.agent != "Codex"));

    let error = pipeline
        .restaff(2, &enabled(&[]), &[], &|_| true)
        .unwrap_err();
    assert!(matches!(error, Error::BadRequest(_)), "{error}");
}

/// A custom lane based on Hard whose plan is approved has no planner left to tell it by.
#[test]
fn a_retry_gives_two_reviewers_of_a_custom_lane_two_agents() {
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Failed, &HARD[2..]);
    pipeline.lane = Lane::Custom;
    for (stage, label) in pipeline.stages.iter_mut().zip([
        "Implementer",
        "Reviewer 1",
        "Reviewer 2",
        "Final Judge & Fixer",
    ]) {
        stage.agent = "Codex".to_owned();
        stage.label = label.to_owned();
    }

    let settings = enabled(&["First", "Second", "Third"]);
    let staffed = pipeline.restaff(0, &settings, &[], &|_| true).unwrap();
    let agents: Vec<_> = staffed.iter().map(|stage| stage.agent.as_str()).collect();
    assert_eq!(agents, ["First", "Second", "Third", "First"]);
}

#[test]
fn a_review_that_is_being_posted_is_not_run_again() {
    let dir = TempDir::new("pipeline-retry-posting");
    let runner = runner(&dir);
    let mut review = running("R1", std::process::id());
    review.kind = WorkKind::PullRequest;
    review.status = PipelineStatus::Failed;
    review.owner_pid = None;
    lock(&runner.submitting_reviews).insert(review.number);
    insert(&runner, review);

    let error = runner
        .retry_pipeline("R1", &enabled(&["Fake"]))
        .unwrap_err();
    assert!(error.to_string().contains("being posted"), "{error}");
}

#[test]
fn retry_is_not_held_up_by_a_pipeline_of_another_issue() {
    let dir = TempDir::new("pipeline-retry-other");
    let runner = runner(&dir);
    let mut old = running("R1", std::process::id());
    old.status = PipelineStatus::Failed;
    old.owner_pid = None;
    insert(&runner, old);

    let mut other = gated("R5");
    other.number = 8;
    insert(&runner, other);

    // It gets as far as launching, which fails here (the fixture's run has no thread) and
    // is undone.
    let retried = runner.retry_pipeline("R1", &enabled(&["Fake"]));
    assert!(
        matches!(&retried, Err(Error::BadRequest(why)) if why.contains("send its notes again")),
        "{retried:?}"
    );
    assert_eq!(
        runner.pipeline("R1").unwrap().status,
        PipelineStatus::Failed
    );
    assert_eq!(runner.claim_owner().unwrap(), std::process::id());
}

#[test]
fn a_stage_past_the_last_is_never_awaited() {
    let pipeline = running("R1", std::process::id());
    let last = pipeline.stages.len() - 1;
    let at = |stage: usize| {
        let mut p = pipeline.clone();
        p.current_stage = stage;
        awaits_launch(&p, stage)
    };
    assert!(at(last));
    assert!(!at(pipeline.stages.len()));

    let mut stopped = pipeline.clone();
    stopped.status = PipelineStatus::Stopped;
    assert!(!awaits_launch(&stopped, stopped.current_stage));
    assert!(!awaits_launch(&pipeline, pipeline.current_stage + 1));
}

#[test]
fn only_a_pipeline_under_way_in_this_process_is_active() {
    let dir = TempDir::new("pipeline-active");
    let runner = runner(&dir);
    insert(
        &runner,
        sample("R1", WorkKind::Issue, PipelineStatus::Completed, &HARD[..1]),
    );
    insert(&runner, running("R2", std::process::id() + 3));
    assert!(
        !runner.has_active_pipeline(),
        "one done, one another process's"
    );
    assert!(!runner.busy());

    // A completed one whose step of Autopilot's is under way keeps the project busy.
    let mut stepping = sample("R4", WorkKind::Issue, PipelineStatus::Completed, &HARD[..1]);
    stepping.autopilot_end = Some(AutopilotEnd::UnderWay);
    insert(&runner, stepping);
    assert!(runner.has_active_pipeline(), "a step under way here");
    assert!(runner.busy(), "a step under way here");
    lock(&runner.pipelines).remove("R4");
    insert(&runner, gated("R3"));
    assert!(runner.has_active_pipeline(), "a gate waiting here");
}

#[test]
fn a_pipeline_at_its_gate_is_active_and_not_counted_as_running() {
    let dir = TempDir::new("pipeline-running-count");
    let runner = runner(&dir);
    assert_eq!(runner.running_pipeline_count(), 0);
    assert_eq!(runner.items_at_gate().first(), None);
    insert(&runner, running("R0", std::process::id()));
    assert!(
        runner.items_at_gate().is_empty(),
        "a running one waits at no gate"
    );
    lock(&runner.pipelines).remove("R0");
    insert(&runner, gated("R1"));
    assert_eq!(runner.items_at_gate().len(), 1);
    insert(
        &runner,
        sample("R2", WorkKind::Issue, PipelineStatus::Completed, &HARD[..1]),
    );
    assert!(runner.has_active_pipeline());
    assert_eq!(
        runner.running_pipeline_count(),
        0,
        "none has an agent at work"
    );
    insert(&runner, running("R3", std::process::id()));
    insert(&runner, running("R4", std::process::id()));
    assert_eq!(runner.running_pipeline_count(), 2);
}

#[test]
fn closing_stops_only_the_pipelines_this_process_runs() {
    let dir = TempDir::new("pipeline-close");
    let runner = runner(&dir);
    let other = std::process::id() + 3;
    insert(&runner, running("R2", other));
    insert(&runner, gated("R3"));
    assert!(
        !runner.has_running_pipeline(),
        "another process's runs there"
    );
    runner.stop_all_pipelines();
    assert_eq!(
        runner.pipeline("R2").unwrap().status,
        PipelineStatus::Running
    );
    assert!(
        !runner.repo.pipelines_file().exists(),
        "nothing changed, nothing written"
    );

    insert(&runner, running("R1", std::process::id()));
    assert!(runner.has_running_pipeline());
    runner.stop_all_pipelines();
    let mine = runner.pipeline("R1").unwrap();
    assert_eq!(mine.status, PipelineStatus::Stopped);
    assert_eq!(
        mine.stages[2].error.as_deref(),
        Some("stopped: Postil closed the project")
    );
    assert_eq!(
        runner.pipeline("R2").unwrap().status,
        PipelineStatus::Running
    );
    assert_eq!(
        runner.pipeline("R3").unwrap().status,
        PipelineStatus::AwaitingGate
    );
}

#[test]
fn a_stop_ends_an_active_pipeline_and_leaves_an_ended_one() {
    let dir = TempDir::new("pipeline-stop");
    let runner = runner(&dir);
    insert(&runner, running("R1", std::process::id()));
    insert(&runner, gated("R2"));

    let mut done = gated("R3");
    done.status = PipelineStatus::Completed;
    insert(&runner, done);

    // Stopping a follow-up asked at the gate leaves the gate waiting.
    runner.stop_running_pipeline("R2");
    assert_eq!(
        runner.pipeline("R2").unwrap().status,
        PipelineStatus::AwaitingGate
    );
    for id in ["R1", "R2", "R3", "R9"] {
        runner.stop_pipeline(id);
    }

    let r1 = runner.pipeline("R1").unwrap();
    assert_eq!(r1.status, PipelineStatus::Stopped);
    assert_eq!(r1.stages[2].status, StageStatus::Failed);
    assert_eq!(r1.stages[2].error.as_deref(), Some("stopped by engineer"));

    let r2 = runner.pipeline("R2").unwrap();
    assert_eq!(r2.status, PipelineStatus::Stopped);
    assert_eq!(r2.stages[1].status, StageStatus::Completed);
    assert_eq!(
        runner.pipeline("R3").unwrap().status,
        PipelineStatus::Completed
    );
}

#[test]
fn a_failed_start_fails_only_the_current_stage_run_it_names() {
    let dir = TempDir::new("pipeline-fail-run");
    let runner = runner(&dir);
    let mut pipeline = running("R1", std::process::id());
    pipeline.stages[2].run_id = Some("R3".to_owned());
    insert(&runner, pipeline);
    insert(&runner, gated("R2"));
    runner.fail_pipeline_run("R1", "R2", "old".to_owned());
    runner.fail_pipeline_run("R2", "R2-1", "at the gate".to_owned());
    runner.fail_pipeline_run("R9", "R3", "gone".to_owned());
    assert_eq!(
        runner.pipeline("R1").unwrap().status,
        PipelineStatus::Running
    );
    assert_eq!(
        runner.pipeline("R2").unwrap().status,
        PipelineStatus::AwaitingGate
    );
    runner.fail_pipeline_run("R1", "R3", "spawn failed".to_owned());
    let failed = runner.pipeline("R1").unwrap();
    assert_eq!(failed.status, PipelineStatus::Failed);
    assert_eq!(failed.stages[2].error.as_deref(), Some("spawn failed"));
}

#[test]
fn stage_runs_lead_back_to_their_pipeline_its_thread_and_its_pull_request_text() {
    let dir = TempDir::new("pipeline-lookups");
    let runner = runner(&dir);
    let mut issue = gated("R1");
    issue.history_run_ids = vec!["R0".to_owned()];
    issue.plan = lane::parse_plan(&reply(PLAN)).ok();
    insert(&runner, issue);

    let mut pr = sample(
        "R7",
        WorkKind::PullRequest,
        PipelineStatus::Completed,
        &HARD[..1],
    );
    pr.created_at = 5;
    pr.title = " Review it ".to_owned();
    pr.stages[0].run_id = Some("R7".to_owned());
    insert(&runner, pr);

    let ids = runner.pipeline_run_ids();
    for id in ["R0", "R1", "R1-0", "R1-1", "R7"] {
        assert!(ids.contains(id), "{id}: {ids:?}");
    }

    assert_eq!(runner.thread_of_pipeline_run("R1-1").as_deref(), Some("R1"));
    assert_eq!(runner.thread_of_pipeline_run("R0").as_deref(), Some("R1"));
    assert_eq!(runner.thread_of_pipeline_run("R8"), None);

    // Another window's, started since this one read the file.
    write_file(&runner.repo.pipelines_file(), &[gated("R9")]);
    assert_eq!(runner.thread_of_pipeline_run("R9-1").as_deref(), Some("R9"));
    assert_eq!(runner.thread_of_pipeline_run("R8"), None);

    // And once that file changed again, the newer one is read, not the one cached.
    write_file(&runner.repo.pipelines_file(), &[gated("R10")]);
    assert_eq!(
        runner.thread_of_pipeline_run("R10-1").as_deref(),
        Some("R10")
    );
    assert_eq!(runner.thread_of_pipeline_run("R9-1"), None);
    assert_eq!(
        runner.pipeline_commit_label("R1-0").as_deref(),
        Some("Issue #7 — stage 0 (Split the slot lock)")
    );
    assert_eq!(
        runner.pipeline_commit_label("R7").as_deref(),
        Some("PR #7 — stage 0 (Review it)")
    );
    assert_eq!(runner.pipeline_commit_label("R0"), None);

    let (title, body) = runner.pipeline_pr_text("R1").unwrap();
    assert_eq!(title, "Split the slot lock (#7)");
    assert!(body.starts_with("Closes #7\n"), "{body}");
    assert!(body.contains("### Summary\nSplit it"), "{body}");
    assert_eq!(runner.pipeline_pr_text("R7"), None);
    assert_eq!(runner.pipeline_pr_text("R9"), None);

    let listed: Vec<String> = runner.pipelines().into_iter().map(|p| p.id).collect();
    assert_eq!(listed, ["R7", "R1"], "newest first");

    // A title of any length on one line, a summary of any length, within GitHub's limits.
    let mut long = sample("R11", WorkKind::Issue, PipelineStatus::Running, &[]);
    long.title = format!("Split\nthe {}", "lock ".repeat(40));
    long.plan = runner.pipeline("R1").unwrap().plan.map(|mut plan| {
        plan.summary = "x".repeat(super::super::pull::BODY_LENGTH);
        plan
    });
    insert(&runner, long);

    let (title, body) = runner.pipeline_pr_text("R11").unwrap();
    assert!(
        title.chars().count() <= super::super::pull::TITLE_LENGTH,
        "{title}"
    );
    assert!(
        title.starts_with("Split the lock") && title.ends_with(" lock… (#7)"),
        "{title}"
    );
    assert!(body.starts_with("Closes #7\n"), "{body}");
    assert!(body.ends_with("(The plan goes on; the rest is in Postil.)"));
    assert!(body.chars().count() < super::super::pull::BODY_LENGTH + 50);

    // A cut inside the summary's code block closes it, so the line below is not code.
    let mut fenced = sample("R14", WorkKind::Issue, PipelineStatus::Running, &[]);
    fenced.plan = runner.pipeline("R1").unwrap().plan.map(|mut plan| {
        plan.summary = format!("```\n{}", "x".repeat(super::super::pull::BODY_LENGTH));
        plan
    });
    insert(&runner, fenced);

    let (_, body) = runner.pipeline_pr_text("R14").unwrap();
    assert!(
        body.ends_with("x\n```\n\n(The plan goes on; the rest is in Postil.)"),
        "{}",
        &body[body.len() - 80..]
    );

    // A body exactly at the limit is kept whole: R12 and R13 differ only in their summary.
    let with_summary = |id: &str, summary: String| {
        let mut pipeline = sample(id, WorkKind::Issue, PipelineStatus::Running, &[]);
        pipeline.plan = runner.pipeline("R1").unwrap().plan.map(|mut plan| {
            plan.summary = summary;
            plan
        });
        insert(&runner, pipeline);

        runner.pipeline_pr_text(id).unwrap().1
    };
    let room = super::super::pull::BODY_LENGTH - with_summary("R12", String::new()).len();
    let full = with_summary("R13", "y".repeat(room));
    assert_eq!(full.chars().count(), super::super::pull::BODY_LENGTH);
    assert!(full.ends_with("y\n"), "kept whole");
}

#[test]
fn a_review_naming_another_pr_s_or_an_unknown_pipeline_is_refused_before_gh() {
    let dir = TempDir::new("pipeline-submit");
    let runner = runner(&dir);
    insert(&runner, gated("R1"));
    insert(
        &runner,
        sample("R2", WorkKind::PullRequest, PipelineStatus::Completed, &[]),
    );

    let submit = |pipeline: Option<&str>, number: u64| {
        runner.submit_pr_review(&SubmitPrReviewRequest {
            pipeline: pipeline.map(str::to_owned),
            number,
            verdict: PrReviewVerdict::Comment,
            body: String::new(),
            comments: Vec::new(),
            last_submitted_at: None,
        })
    };
    for (pipeline, number) in [(Some("R1"), 7), (Some("R2"), 8)] {
        let error = submit(pipeline, number).unwrap_err();
        assert!(
            matches!(error, Error::BadRequest(_)),
            "{pipeline:?}: {error}"
        );
    }

    // One not kept (pruned once finished) is said to be gone, not another PR's.
    assert!(matches!(
        submit(Some("R9"), 7),
        Err(Error::NoSuchPipeline { id }) if id == "R9"
    ));

    // The right one, or none, goes on to `gh`, which this runner's search path lacks.
    assert!(matches!(submit(Some("R2"), 7), Err(Error::NoGh)));
    assert!(matches!(submit(None, 8), Err(Error::NoGh)));
    assert!(runner.pipeline("R2").unwrap().pr_review_submitted.is_none());
    assert!(matches!(submit(None, 0), Err(Error::BadRequest(_))));

    // A post of a review of PR #7 under way: a second one waits for it, of whatever
    // pipeline. The one that ended (above, with no `gh`) holds nothing.
    lock(&runner.submitting_reviews).insert(7);

    let error = submit(Some("R2"), 7).unwrap_err();
    assert!(
        matches!(&error, Error::PipelineConflict(m) if m.contains("being posted already")),
        "{error}"
    );
    assert!(matches!(submit(None, 8), Err(Error::NoGh)));
    assert_eq!(*lock(&runner.submitting_reviews), HashSet::from([7]));
}

#[test]
fn every_stage_s_prompt_names_its_task() {
    let dir = TempDir::new("pipeline-prompts");
    let runner = runner(&dir);
    let kinds = [StageKind::Plan, StageKind::PlanJudge, StageKind::Implement]
        .into_iter()
        .chain([StageKind::ReviewPropose, StageKind::ReviewJudge]);
    let stages: Vec<StageKind> = kinds.collect();
    for (kind, writable) in [
        (WorkKind::Issue, false),
        (WorkKind::PullRequest, false),
        (WorkKind::PullRequest, true),
    ] {
        let mut pipeline = sample("R1", kind, PipelineStatus::Running, &stages);
        pipeline.writable_pr = writable;
        pipeline.pr_diff = Some(Arc::from("diff --git a/x b/x\n"));
        for (index, stage) in stages.iter().enumerate() {
            let prompt = runner.build_stage_prompt(&pipeline, index, Some("Smaller."));
            assert!(
                prompt.contains("Split the slot lock"),
                "{kind:?} {writable} {index}: {prompt}"
            );

            // Only an issue's implementer and its judge that fixes write the pull request
            // Postil opens: a pull request's work goes to the one there already.
            let writes = kind == WorkKind::Issue
                && matches!(stage, StageKind::Implement | StageKind::ReviewJudge);
            assert_eq!(
                prompt.contains("<pull-request>"),
                writes,
                "{kind:?} {writable} {index}: {prompt}"
            );
        }
    }
}

/// Each stage's prompt takes the wording of the agent that runs that stage, and no other's.
#[test]
fn a_read_only_stage_s_prompt_fits_the_agent_that_runs_it() {
    let dir = TempDir::new("pipeline-agent-wording");
    let runner = runner(&dir);
    let stages = [
        StageKind::Plan,
        StageKind::PlanJudge,
        StageKind::ReviewPropose,
    ];
    for kind in [WorkKind::Issue, WorkKind::PullRequest] {
        let mut pipeline = sample("R1", kind, PipelineStatus::Running, &stages);
        for claude in 0..stages.len() {
            for (index, stage) in pipeline.stages.iter_mut().enumerate() {
                let agent = if index == claude { "Claude" } else { "Grok" };
                agent.clone_into(&mut stage.agent);
            }

            for index in 0..stages.len() {
                let prompt = runner.build_stage_prompt(&pipeline, index, None);
                assert_eq!(
                    prompt.contains("shell commands that only read"),
                    index == claude,
                    "{kind:?} {index}: {prompt}"
                );
                assert_eq!(
                    prompt.contains("Do not run shell or terminal commands"),
                    index != claude,
                    "{kind:?} {index}: {prompt}"
                );
            }
        }
    }
}

/// A plan is the engineer's word only past the Plan Gate, or when it came from Planning Mode,
/// which leaves the pipeline no stage that plans.
#[test]
fn a_plan_is_told_as_approved_only_when_an_engineer_approved_it() {
    let dir = TempDir::new("pipeline-plan-approved");
    let runner = runner(&dir);
    let doc: PlanDocument = serde_json::from_str(r#"{"summary":"Split it"}"#).unwrap();
    for (stages, human_gate, approved) in [
        (&HARD[..], true, true),
        (&HARD[..], false, false),
        (&HARD[2..], false, true),
        (&[StageKind::Plan, StageKind::Implement][..], true, false),
    ] {
        let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, stages);
        pipeline.human_gate = human_gate;
        pipeline.plan = Some(doc.clone());
        let implement = stages
            .iter()
            .position(|&stage| stage == StageKind::Implement)
            .unwrap();

        let prompt = runner.build_stage_prompt(&pipeline, implement, None);
        assert_eq!(
            prompt.contains("the engineer has settled what it covers"),
            approved,
            "{stages:?} {human_gate}: {prompt}"
        );
    }
}

#[test]
fn a_retried_plan_stage_plans_again_with_the_gate_s_feedback() {
    let dir = TempDir::new("pipeline-retry-feedback");
    let runner = runner(&dir);
    let mut pipeline = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Running,
        &[StageKind::Plan],
    );
    let plain = runner.build_stage_prompt(&pipeline, 0, None);
    assert!(!plain.contains("Revision feedback"), "{plain}");
    pipeline.revision_feedback = Some("Smaller steps.".to_owned());

    // A retry passes no feedback of its own: the stored one is used.
    let retried = runner.build_stage_prompt(&pipeline, 0, None);
    assert!(retried.contains("Smaller steps."), "{retried}");

    // A new revise's feedback is the one sent.
    let revised = runner.build_stage_prompt(&pipeline, 0, Some("Fewer files."));
    assert!(revised.contains("Fewer files.") && !revised.contains("Smaller steps."));

    // Kept on disk with the pipeline, and left out of the file when there is none.
    let json = serde_json::to_value(&pipeline).unwrap();
    assert_eq!(json["revisionFeedback"], "Smaller steps.");
    pipeline.revision_feedback = None;
    let json = serde_json::to_value(&pipeline).unwrap();
    assert!(json.get("revisionFeedback").is_none(), "{json}");

    // The plan the feedback is about, and its judge's critique, are kept with it: the planner
    // is a fresh agent each time, on a retry as on the revise itself.
    assert!(!retried.contains("Previous plan"), "{retried}");
    assert!(json.get("revisedPlan").is_none(), "{json}");
    pipeline.revision_feedback = Some("Smaller steps.".to_owned());
    pipeline.revised_plan = Some(RevisedPlan {
        plan: lane::parse_plan(
            "```json\n{\"summary\":\"Split the slot lock\",\"approach\":\"Two locks\"}\n```",
        )
        .unwrap(),
        judge: Some(PlanJudgeResult {
            verdict: "revise".to_owned(),
            critique: "One lock is taken across git.".to_owned(),
            proposals: Vec::new(),
        }),
        edited: false,
    });
    for feedback in [None, Some("Fewer files.")] {
        let prompt = runner.build_stage_prompt(&pipeline, 0, feedback);
        let said = feedback.unwrap_or("Smaller steps.");
        assert!(
            prompt.contains(&format!(
                "Previous plan:\n\n```text\nSummary: Split the slot lock\nApproach: Two \
                 locks\n```\n\nThe Plan Judge's verdict on it: revise\n\nThe Plan Judge's \
                 critique:\n\n```text\nOne lock is taken across git.\n```\n\nRevision feedback \
                 from the engineer on your previous plan:\n{said}\n"
            )),
            "{prompt}"
        );
    }

    // On disk with the pipeline, and read back as it was.
    let json = serde_json::to_value(&pipeline).unwrap();
    assert_eq!(
        json["revisedPlan"]["plan"]["summary"],
        "Split the slot lock"
    );
    assert_eq!(json["revisedPlan"]["judge"]["verdict"], "revise");

    let read: PipelineRun = serde_json::from_value(json).unwrap();
    assert_eq!(read.revised_plan, pipeline.revised_plan);
}

/// An agent wrote its new test with `cat > tests/new.py` (2026-12-17): the reviewers were shown
/// the fix alone, as if it came without a test.
#[test]
fn a_review_shows_the_files_a_command_wrote() {
    let dir = TempDir::new("pipeline-command-edits");
    let runner = runner(&dir);

    fs::write(dir.path().join("fix.py"), "old\n").unwrap();
    fs::write(dir.path().join("gone.py"), "gone\n").unwrap();

    let before = runner.repo.snapshot().unwrap();

    fs::write(dir.path().join("fix.py"), "new\n").unwrap();
    fs::write(dir.path().join("new.py"), "made\n").unwrap();
    fs::remove_file(dir.path().join("gone.py")).unwrap();

    let after = runner.repo.snapshot().unwrap();

    let reported = || review::Work {
        prompt: String::new(),
        reply: String::new(),
        diffs: vec![review::Diff {
            path: "fix.py".to_owned(),
            before: Some("old\n".to_owned()),
            after: "new\n".to_owned(),
        }],
        unshown: Vec::new(),
        report: None,
        memories: review::MemoryBlock::default(),
    };
    let mut work = reported();
    runner.add_command_edits(&mut work, Some(&before), Some(&after));

    let shown: Vec<_> = work
        .diffs
        .iter()
        .map(|diff| (diff.path.as_str(), diff.before.as_deref(), &*diff.after))
        .collect();
    assert_eq!(
        shown,
        [
            ("fix.py", Some("old\n"), "new\n"),
            ("gone.py", Some("gone\n"), ""),
            ("new.py", None, "made\n"),
        ],
        "the agent's own edit once, then the rest"
    );

    assert_eq!(work.unshown, Vec::<String>::new());

    // The review of an issue's implementation is shown them too.
    let runs = runner.repo.runs_dir();
    fs::create_dir_all(&runs).unwrap();

    let opened = || {
        Run::create(&runs, InThread::New, None, |_| {
            Ok(Opening {
                agent: "Fake",
                effort: EffortChoice::default(),
                notes: Vec::new(),
                prompt: "p".to_owned(),
                origin: Origin::Notes,
                read_only: false,
            })
        })
        .unwrap()
    };
    let run = opened();
    run.record_snapshot(Point::Before, before.clone());
    run.record_snapshot(Point::After, after.clone());

    let mut pipeline = running("R1", std::process::id());
    pipeline.implement_run_id = Some(run.state().header.id.clone());
    let reviewed = runner.work_for_issue_review(&pipeline, pipeline.memory_block());
    assert_eq!(reviewed.diffs.len(), 3);

    // What has no text to show, or is past the most shown, is named.
    fs::write(dir.path().join("blob"), [0xff, 0x00]).unwrap();
    for n in 0..MAX_DIFF_FILES {
        fs::write(dir.path().join(format!("many{n:02}")), "x").unwrap();
    }

    let many = runner.repo.snapshot().unwrap();
    let mut work = reported();
    runner.add_command_edits(&mut work, Some(&after), Some(&many));
    assert_eq!(work.diffs.len(), 1 + MAX_DIFF_FILES - 1);
    assert_eq!(work.unshown, ["blob", "many63"]);

    // Once more, as a pipeline's final review has it: what is shown by now is not named.
    runner.add_command_edits(&mut work, Some(&after), Some(&many));
    assert_eq!(work.diffs.len(), 1 + MAX_DIFF_FILES);
    assert_eq!(work.unshown, ["blob"]);

    // A file that stops being text, or starts to, is not one emptied or made.
    fs::write(dir.path().join("new.py"), [0xff, 0x00]).unwrap();
    fs::write(dir.path().join("blob"), "text\n").unwrap();

    let turned = runner.repo.snapshot().unwrap();
    let mut work = reported();
    runner.add_command_edits(&mut work, Some(&many), Some(&turned));
    assert_eq!(work.diffs.len(), 1);
    assert_eq!(work.unshown, ["blob", "new.py"]);

    // The final review of a pipeline that changed only such a file names it too.
    fs::write(dir.path().join("new.py"), [0xff, 0x01]).unwrap();

    let only = runner.repo.snapshot().unwrap();
    let run = opened();
    run.record_snapshot(Point::Before, turned);
    run.record_snapshot(Point::After, only);
    pipeline.implement_run_id = Some(run.state().header.id.clone());
    pipeline.status = PipelineStatus::Completed;
    let inputs = runner.pipeline_review_inputs("R1", &pipeline).unwrap();
    assert_eq!(inputs.work.diffs.len(), 0);
    assert_eq!(inputs.work.unshown, ["new.py"]);
    assert_eq!(inputs.files, ["new.py"]);

    // No snapshot after the run, or one that changed nothing: the edits alone.
    for after in [None, Some(before.as_str())] {
        let mut work = reported();
        runner.add_command_edits(&mut work, Some(&before), after);
        assert_eq!(work.diffs.len(), 1);
    }
}

#[test]
fn an_issue_review_without_its_implementation_run_reviews_the_issue_text() {
    let dir = TempDir::new("pipeline-issue-work");
    let runner = runner(&dir);
    let mut pipeline = running("R1", std::process::id());
    pipeline.implement_run_id = Some("R3".to_owned());
    pipeline.memories = vec![HubMemoryHit {
        id: "mem_1".to_owned(),
        summary: "s".to_owned(),
        kind: None,
    }];
    let work = runner.work_for_issue_review(&pipeline, pipeline.memory_block());
    assert!(
        work.prompt
            .contains("\n\nGitHub Issue #7: Split the slot lock\n")
            && work.prompt.contains("Runs wait on each other."),
        "{}",
        work.prompt
    );
    for implementer_only in [
        "Implement the solution",
        "Recall team memory",
        crate::report::ASK,
    ] {
        assert!(!work.prompt.contains(implementer_only), "{}", work.prompt);
    }

    assert!(work.reply.is_empty() && work.diffs.is_empty() && work.report.is_none());
    assert!(work.memories.contains("mem_1"));
}

#[test]
fn an_owner_is_alive_while_it_holds_its_lock_and_not_after() {
    let dir = TempDir::new("pipeline-owner");
    let file = dir.path().join("postil/pipelines.json");
    let other = std::process::id() + 1;
    assert!(!other_owner_alive(&file, other), "no lock file: gone");

    // Another process's lock, held: the pipeline is still running there.
    let path = owner_lock_file(&file, other);
    fs::create_dir_all(path.parent().unwrap()).unwrap();

    let held = fs::File::create(&path).unwrap();
    held.try_lock().unwrap();
    assert!(other_owner_alive(&file, other));

    // Released (a crash releases it too): gone, and its file is cleaned up. A process
    // another test forks meanwhile holds a copy of the lock until it execs, a moment.
    drop(held);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while other_owner_alive(&file, other) {
        assert!(
            std::time::Instant::now() < deadline,
            "the lock was never let go"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    assert!(!path.exists());

    // This process's own is never "another" owner, and dropping it removes its file.
    let mine = hold_owner_lock(&file).unwrap();
    let own_path = owner_lock_file(&file, std::process::id());
    assert!(own_path.exists());
    assert!(!other_owner_alive(&file, std::process::id()));
    drop(mine);
    assert!(!own_path.exists());
    assert!(!other_owner_alive(&file, 0));
}

#[test]
fn a_save_moves_a_pr_diff_to_its_own_file_and_it_is_read_from_there() {
    let dir = TempDir::new("pipeline-diff");
    let file = dir.path().join("postil/pipelines.json");
    let json = serde_json::json!({
        "version": PIPELINES_VERSION,
        "pipelines": [],
    });

    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, json.to_string()).unwrap();
    assert_eq!(load_pipelines(&file).len(), 0);

    let mut map = HashMap::new();
    let pipeline = PipelineRun {
        id: "P1".to_owned(),
        lane: Lane::Middle,
        kind: WorkKind::PullRequest,
        number: 4,
        title: "t".to_owned(),
        body: String::new(),
        url: String::new(),
        labels: Vec::new(),
        base_branch: None,
        head_branch: None,
        head_oid: None,
        pr_diff: Some(Arc::from("diff --git a/x b/x\n")),
        diff_left_out: None,
        human_gate: false,
        use_memory: false,
        status: PipelineStatus::Completed,
        current_stage: 0,
        stages: Vec::new(),
        plan: None,
        plan_edited: false,
        plan_by_engineer: false,
        plan_reply: None,
        plan_judge: None,
        accepted_proposals: Vec::new(),
        extra_instructions: None,
        ci_context: None,
        revision_feedback: None,
        revised_plan: None,
        evaluation: None,
        issue_words: None,
        talk: None,
        plan_read_to: None,
        findings: Vec::new(),
        memories: Vec::new(),
        implement_run_id: None,
        history_run_ids: Vec::new(),
        earlier_tries: Vec::new(),
        decision: None,
        pr_review_submitted: None,
        writable_pr: false,
        resolve_conflicts: false,
        conflict_base_oid: None,
        owner_pid: None,
        created_at: 1,
        pull_text: None,
        autopilot: None,
        autopilot_end: None,
        own_check: None,
        seen: None,
    };
    map.insert(pipeline.id.clone(), pipeline);
    save_pipelines(&file, &mut map);

    let written = fs::read_to_string(&file).unwrap();
    assert!(!written.contains("diff --git"), "{written}");
    assert_eq!(
        fs::read_to_string(pipeline_diff_file(&file, "P1")).unwrap(),
        "diff --git a/x b/x\n"
    );

    let loaded = load_pipelines(&file);
    assert_eq!(loaded["P1"].pr_diff, None, "read only when asked for");
    assert_eq!(
        pr_diff_of(&file, &loaded["P1"]).as_deref(),
        Some("diff --git a/x b/x\n")
    );
    assert!(read_pipelines_summary(&file)[0].pr_diff.is_none());
}

#[test]
fn delete_work_item_removes_finished_pipeline_logs_diff_and_refuses_active() {
    let dir = TempDir::new("work-delete");
    let runner = runner(&dir);
    let file = runner.repo.pipelines_file();
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    let mut done_pipe = sample(
        "R1",
        WorkKind::PullRequest,
        PipelineStatus::Completed,
        &[StageKind::ReviewPropose],
    );
    done_pipe.stages[0].run_id = Some("R2".to_owned());
    done_pipe.pr_diff = Some(Arc::from("diff --git a/a b/a\n"));
    done_pipe.pr_review_submitted = Some(PrSubmitted {
        requested: None,
        verdict: crate::github::PrReviewVerdict::Approve,
        comments_count: 0,
        submitted_at: 100,
    });

    let active_pipe = sample(
        "R3",
        WorkKind::Issue,
        PipelineStatus::AwaitingGate,
        &[StageKind::Plan, StageKind::Implement],
    );

    {
        let mut map = lock(&runner.pipelines);
        map.insert(done_pipe.id.clone(), done_pipe);
        map.insert(active_pipe.id.clone(), active_pipe);
        save_pipelines(&file, &mut map);
    }

    let header = |id: &str| {
        format!(
            "{{\"version\":10,\"id\":\"{id}\",\"agent\":\"Fake\",\"notes\":[],\"prompt\":\"work\",\"startedAt\":1}}\n"
        )
    };
    fs::write(runs_dir.join("R1.jsonl"), header("R1")).unwrap();
    fs::write(runs_dir.join("R2.jsonl"), header("R2")).unwrap();
    fs::write(runs_dir.join("R3.jsonl"), header("R3")).unwrap();
    assert!(pipeline_diff_file(&file, "R1").exists());

    // Active pipeline must be refused.
    assert!(matches!(
        runner.delete_work_item("R3"),
        Err(Error::PipelineConflict(_))
    ));
    assert!(runner.pipeline("R3").is_some());
    assert!(runs_dir.join("R3.jsonl").exists());

    // Finished pipeline deletes pipeline entry, stage logs, and diff file.
    let report = runner.delete_work_item("R1").unwrap();
    assert_eq!(report.removed_pipelines, 1);
    assert_eq!(report.removed_runs, 2);
    assert_eq!(
        report.deleted_runs,
        ["R1", "R2"],
        "named for the page to stop asking"
    );
    assert!(report.freed_bytes > 0);
    assert!(runner.pipeline("R1").is_none());
    assert!(!runs_dir.join("R1.jsonl").exists());
    assert!(!runs_dir.join("R2.jsonl").exists());
    assert!(!pipeline_diff_file(&file, "R1").exists());

    // Persisted pipelines.json dropped R1 permanently and kept R3.
    let reloaded = load_pipelines(&file);
    assert!(!reloaded.contains_key("R1"));
    assert!(reloaded.contains_key("R3"));
}

fn seed_test_thread(
    repo: &Repo,
    wt_base: &Path,
    id: &str,
    state: crate::thread::State,
    ahead: bool,
) {
    let fork = "1111111111111111111111111111111111111111";
    let tip = if ahead {
        "2222222222222222222222222222222222222222"
    } else {
        fork
    };
    crate::thread::add(
        repo,
        &crate::thread::Thread {
            id: id.to_owned(),
            path: wt_base.join(id),
            branch: format!("postil/{id}-test"),
            fork: fork.to_owned(),
            base: None,
            tip: tip.to_owned(),
            last_run: 1,
            state,
            skipped: Vec::new(),
            cloned: Vec::new(),
            pull_request: None,
            mode: crate::thread::Mode::Work,
            untrusted: false,
            session: None,
        },
    )
    .unwrap();
}

#[test]
fn clear_done_work_sweeps_safe_done_items_and_orphans_while_preserving_active_and_unapplied() {
    let dir = TempDir::new("work-clear-done");
    let runner = runner(&dir);
    let file = runner.repo.pipelines_file();
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    // R1: unapplied Issue (keep), R2: stopped Issue (clear), R3: unsubmitted PR (keep),
    // R4: active gate (keep).
    let seeded = [
        sample(
            "R1",
            WorkKind::Issue,
            PipelineStatus::Completed,
            &[StageKind::Implement],
        ),
        sample(
            "R2",
            WorkKind::Issue,
            PipelineStatus::Stopped,
            &[StageKind::Implement],
        ),
        sample(
            "R3",
            WorkKind::PullRequest,
            PipelineStatus::Completed,
            &[StageKind::ReviewPropose],
        ),
        sample(
            "R4",
            WorkKind::Issue,
            PipelineStatus::AwaitingGate,
            &[StageKind::Plan, StageKind::Implement],
        ),
    ];
    {
        let mut map = lock(&runner.pipelines);
        for p in seeded {
            map.insert(p.id.clone(), p);
        }
        save_pipelines(&file, &mut map);
    }

    let wt = dir.path().join("wt");
    seed_test_thread(&runner.repo, &wt, "R1", crate::thread::State::Open, true);
    seed_test_thread(
        &runner.repo,
        &wt,
        "R2",
        crate::thread::State::Discarded,
        false,
    );
    seed_test_thread(
        &runner.repo,
        &wt,
        "R5",
        crate::thread::State::Applied,
        false,
    );

    for (id, extra) in [
        ("R1", ""),
        ("R2", ""),
        ("R3", ""),
        ("R4", ""),
        ("R5", ""),
        ("R6", ",\"readOnly\":true,\"plan\":\"P1\""),
    ] {
        let line = format!(
            "{{\"version\":10,\"id\":\"{id}\",\"agent\":\"Fake\",\"notes\":[],\"prompt\":\"work\",\"startedAt\":1{extra}}}\n"
        );
        fs::write(runs_dir.join(format!("{id}.jsonl")), line).unwrap();
    }

    // R7: Unreadable/corrupt log must be preserved by clear_done_work.
    fs::write(runs_dir.join("R7.jsonl"), "not-valid-json\n").unwrap();

    let report = runner.clear_done_work().unwrap();
    assert_eq!(report.removed_pipelines, 1, "only R2 pipeline cleared");
    assert_eq!(report.removed_threads, 2, "R2 and R5 threads cleared");
    assert_eq!(report.removed_runs, 3, "R2, R5, and orphaned R6 cleared");
    assert_eq!(report.deleted_runs, ["R2", "R5", "R6"]);
    assert_eq!(report.kept_unapplied, 1, "R1 unapplied worktree kept");
    assert!(report.freed_bytes > 0);
    assert!(runs_dir.join("R7.jsonl").exists(), "unreadable R7 kept");

    for kept in ["R1", "R3", "R4"] {
        assert!(runner.pipeline(kept).is_some(), "{kept} pipeline kept");
        assert!(
            runs_dir.join(format!("{kept}.jsonl")).exists(),
            "{kept} log kept"
        );
    }

    assert!(crate::thread::find(&runner.repo, "R1").unwrap().is_some());
    for gone in ["R2", "R5", "R6"] {
        assert!(runner.pipeline(gone).is_none(), "{gone} pipeline gone");
        assert!(
            !runs_dir.join(format!("{gone}.jsonl")).exists(),
            "{gone} log gone"
        );
        assert!(crate::thread::find(&runner.repo, gone).unwrap().is_none());
    }
}

/// A finished ask's thread stays open, to ask on: Clear keeps it, its log and its notes, and
/// counts it, so its toast says why nothing was removed (issue #364).
#[test]
fn clear_done_work_keeps_finished_asks_and_counts_them() {
    let dir = TempDir::new("work-clear-asks");
    let runner = runner(&dir);
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    let fork = "1111111111111111111111111111111111111111";
    crate::thread::add(
        &runner.repo,
        &crate::thread::Thread {
            id: "R1".to_owned(),
            path: dir.path().join("wt").join("R1"),
            branch: "postil/R1-ask".to_owned(),
            fork: fork.to_owned(),
            base: None,
            tip: fork.to_owned(),
            last_run: 1,
            state: crate::thread::State::Open,
            skipped: Vec::new(),
            cloned: Vec::new(),
            pull_request: None,
            mode: crate::thread::Mode::Read,
            untrusted: false,
            session: None,
        },
    )
    .unwrap();

    let line = "{\"version\":10,\"id\":\"R1\",\"agent\":\"Fake\",\"notes\":[\"N1\"],\
                \"prompt\":\"Why?\",\"startedAt\":1}\n";
    fs::write(runs_dir.join("R1.jsonl"), line).unwrap();

    let report = runner.clear_done_work().unwrap();

    assert_eq!(report.kept_asks, 1);
    assert_eq!(report.removed_threads, 0);
    assert_eq!(report.deleted_runs, Vec::<String>::new());
    assert!(runs_dir.join("R1.jsonl").exists(), "the ask's log kept");
    assert!(crate::thread::find(&runner.repo, "R1").unwrap().is_some());
}

#[test]
fn deleting_finished_work_leaves_no_note_naming_a_deleted_run() {
    let dir = TempDir::new("work-delete-notes");
    let runner = runner(&dir);
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();
    for (id, notes) in [("R1", "\"N1\",\"N2\""), ("R2", "\"N4\""), ("R3", "\"N5\"")] {
        let line = format!(
            "{{\"version\":10,\"id\":\"{id}\",\"agent\":\"Fake\",\"notes\":[{notes}],\"prompt\":\"work\",\"startedAt\":1}}\n"
        );
        fs::write(runs_dir.join(format!("{id}.jsonl")), line).unwrap();
    }

    let note = |id: &str, state: &str, intent: &str| {
        format!(
            "{{\"id\":\"{id}\",\"path\":\"a.txt\",\"target\":\"file\",\"body\":\"Why?\",\
             \"state\":{state},\"intent\":\"{intent}\"}}"
        )
    };
    let notes = [
        note("N1", r#"{"kind":"sent","run":"R1"}"#, "ask"),
        note("N2", r#"{"kind":"sent","run":"R1"}"#, "change"),
        note("N3", r#"{"kind":"resolved","run":"R1"}"#, "change"),
        note("N4", r#"{"kind":"sent","run":"R2"}"#, "ask"),
        note("N5", r#"{"kind":"sent","run":"R3"}"#, "change"),
        // Never sent, and sent in a run whose id starts as a deleted one's: both stay.
        note("N6", r#"{"kind":"open"}"#, "change"),
        note("N7", r#"{"kind":"sent","run":"R10"}"#, "ask"),
    ];
    fs::write(
        runner.repo.review_file(),
        format!(
            "{{\"version\":8,\"nextId\":8,\"notes\":[{}]}}",
            notes.join(",")
        ),
    )
    .unwrap();

    let states = || {
        let review: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(runner.repo.review_file()).unwrap()).unwrap();
        review["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|note| {
                (
                    note["id"].as_str().unwrap().to_owned(),
                    note["state"].clone(),
                )
            })
            .collect::<Vec<_>>()
    };

    let resolved = serde_json::json!({ "kind": "resolved" });
    let open = serde_json::json!({ "kind": "open" });
    let sent_r10 = serde_json::json!({ "kind": "sent", "run": "R10" });

    // The ask sent in the deleted run goes with it; the other notes that named it are
    // resolved with no run, and the rest stay as they were.
    let report = runner.delete_work_item("R1").unwrap();
    assert_eq!(report.deleted_runs, ["R1"]);
    assert_eq!(
        states(),
        [
            ("N2".to_owned(), resolved.clone()),
            ("N3".to_owned(), resolved.clone()),
            (
                "N4".to_owned(),
                serde_json::json!({ "kind": "sent", "run": "R2" })
            ),
            (
                "N5".to_owned(),
                serde_json::json!({ "kind": "sent", "run": "R3" })
            ),
            ("N6".to_owned(), open.clone()),
            ("N7".to_owned(), sent_r10.clone()),
        ]
    );

    // Clear sweeps the other finished runs, and their notes as well (issue #363).
    let report = runner.clear_done_work().unwrap();
    assert_eq!(report.deleted_runs, ["R2", "R3"]);
    assert_eq!(
        states(),
        [
            ("N2".to_owned(), resolved.clone()),
            ("N3".to_owned(), resolved.clone()),
            ("N5".to_owned(), resolved),
            ("N6".to_owned(), open),
            ("N7".to_owned(), sent_r10),
        ]
    );
}

/// Notes left naming runs whose logs are gone, as deletes before #363 left them, are mended as
/// a runner starts: each is resolved with no run, an ask too, its text kept; a note of a run
/// whose log is there, or of no run Postil gives, stays. Another window creating a run holds
/// `runs/active.lock`, and nothing is mended meanwhile (issue #375).
#[test]
fn a_runner_resolves_notes_naming_a_run_whose_log_is_gone_and_keeps_their_text() {
    let dir = TempDir::new("notes-gone-runs");
    let first = runner(&dir);
    let runs_dir = first.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    let line = "{\"version\":10,\"id\":\"R1\",\"agent\":\"Fake\",\"notes\":[\"N1\"],\
                \"prompt\":\"work\",\"startedAt\":1}\n";
    fs::write(runs_dir.join("R1.jsonl"), line).unwrap();

    let note = |id: &str, state: &str, intent: &str| {
        format!(
            "{{\"id\":\"{id}\",\"path\":\"a.txt\",\"target\":\"file\",\"body\":\"Why {id}?\",\
             \"state\":{state},\"intent\":\"{intent}\"}}"
        )
    };
    let notes = [
        note("N1", r#"{"kind":"sent","run":"R1"}"#, "change"),
        note("N2", r#"{"kind":"sent","run":"R21"}"#, "ask"),
        note("N3", r#"{"kind":"sent","run":"R22"}"#, "change"),
        note("N4", r#"{"kind":"resolved","run":"R23"}"#, "change"),
        note("N5", r#"{"kind":"open"}"#, "change"),
        note("N6", r#"{"kind":"sent","run":"x9"}"#, "change"),
    ];
    fs::write(
        first.repo.review_file(),
        format!(
            "{{\"version\":8,\"nextId\":7,\"notes\":[{}]}}",
            notes.join(",")
        ),
    )
    .unwrap();

    let notes = || {
        let review: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(first.repo.review_file()).unwrap()).unwrap();
        review["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|note| {
                (
                    note["id"].as_str().unwrap().to_owned(),
                    note["body"].as_str().unwrap().to_owned(),
                    note["state"].clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    let before = notes();

    // A run being created in another window holds the lock: nothing is mended yet.
    let held = crate::run::log::try_run_lock(&runs_dir).unwrap();
    drop(runner(&dir));
    assert_eq!(notes(), before);
    drop(held);

    drop(runner(&dir));

    let resolved = serde_json::json!({ "kind": "resolved" });
    let kept = |id: &str, state: serde_json::Value| (id.to_owned(), format!("Why {id}?"), state);
    assert_eq!(
        notes(),
        [
            kept("N1", serde_json::json!({ "kind": "sent", "run": "R1" })),
            kept("N2", resolved.clone()),
            kept("N3", resolved.clone()),
            kept("N4", resolved),
            kept("N5", serde_json::json!({ "kind": "open" })),
            kept("N6", serde_json::json!({ "kind": "sent", "run": "x9" })),
        ]
    );
}

fn seed_pr_thread(repo: &Repo, wt_base: &Path, id: &str, pr_num: u64, pushed: bool) {
    let fork = "1111111111111111111111111111111111111111";
    let tip = "2222222222222222222222222222222222222222";
    crate::thread::add(
        repo,
        &crate::thread::Thread {
            id: id.to_owned(),
            path: wt_base.join(id),
            branch: format!("postil/{id}-test"),
            fork: fork.to_owned(),
            base: None,
            tip: tip.to_owned(),
            last_run: 1,
            state: crate::thread::State::Open,
            skipped: Vec::new(),
            cloned: Vec::new(),
            pull_request: Some(crate::thread::PullRequest {
                url: format!("https://github.com/o/r/pull/{pr_num}"),
                state: crate::thread::PullState::Open,
                last_pushed: Some(if pushed { tip } else { fork }.to_owned()),
                last_pushed_at: None,
                is_draft: Some(false),
                is_draft_at: None,
                target_ref: None,
            }),
            mode: crate::thread::Mode::Work,
            untrusted: false,
            session: None,
        },
    )
    .unwrap();
}

#[test]
fn retire_for_closed_pr_or_issues_retires_clean_items_and_guards_active_or_unpushed() {
    let dir = TempDir::new("work-auto-retire");
    let runner = runner(&dir);
    let file = runner.repo.pipelines_file();
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    let make = |id, kind, num, status, stage| {
        let mut p = sample(id, kind, status, &[stage]);
        p.number = num;
        p
    };
    let pipes = [
        // R1: Completed Issue #42 with pushed PR #90 -> safe to retire.
        make(
            "R1",
            WorkKind::Issue,
            42,
            PipelineStatus::Completed,
            StageKind::Implement,
        ),
        // R2: Completed PR #90 review pipeline -> safe to retire.
        make(
            "R2",
            WorkKind::PullRequest,
            90,
            PipelineStatus::Completed,
            StageKind::ReviewPropose,
        ),
        // R3: Active (Running) Issue #42 -> MUST NOT retire.
        make(
            "R3",
            WorkKind::Issue,
            42,
            PipelineStatus::Running,
            StageKind::Implement,
        ),
        // R4: Completed Issue #42 with unpushed local commits -> MUST NOT retire.
        make(
            "R4",
            WorkKind::Issue,
            42,
            PipelineStatus::Completed,
            StageKind::Implement,
        ),
        // R5: Unrelated Issue #99 -> MUST NOT retire.
        make(
            "R5",
            WorkKind::Issue,
            99,
            PipelineStatus::Completed,
            StageKind::Implement,
        ),
    ];
    {
        let mut map = lock(&runner.pipelines);
        for p in pipes {
            map.insert(p.id.clone(), p);
        }
        save_pipelines(&file, &mut map);
    }

    let wt = dir.path().join("wt");
    seed_pr_thread(&runner.repo, &wt, "R1", 90, true);
    seed_pr_thread(&runner.repo, &wt, "R4", 90, false);
    for id in ["R1", "R2", "R3", "R4", "R5"] {
        let line = format!(
            "{{\"version\":10,\"id\":\"{id}\",\"agent\":\"Fake\",\"notes\":[],\"prompt\":\"work\",\"startedAt\":1}}\n"
        );
        fs::write(runs_dir.join(format!("{id}.jsonl")), line).unwrap();
    }

    let retired = runner.retire_for_closed_pr_or_issues(Some(90), &[42]);
    assert_eq!(retired, 2, "only clean R1 and R2 retired");
    for gone in ["R1", "R2"] {
        assert!(runner.pipeline(gone).is_none(), "{gone} pipeline retired");
        assert!(
            !runs_dir.join(format!("{gone}.jsonl")).exists(),
            "{gone} log retired"
        );
        assert!(crate::thread::find(&runner.repo, gone).unwrap().is_none());
    }

    for kept in ["R3", "R4", "R5"] {
        assert!(runner.pipeline(kept).is_some(), "{kept} pipeline kept");
        assert!(
            runs_dir.join(format!("{kept}.jsonl")).exists(),
            "{kept} log kept"
        );
    }

    assert!(
        crate::thread::find(&runner.repo, "R4").unwrap().is_some(),
        "R4 thread with unpushed commits must be preserved"
    );
}

#[test]
fn closing_issue_does_not_retire_pipeline_with_still_open_pr_and_clear_done_keeps_open_prs() {
    let dir = TempDir::new("work-keep-open-pr");
    let runner = runner(&dir);
    let file = runner.repo.pipelines_file();
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    let mut open_pr_pipe = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[StageKind::Implement],
    );
    open_pr_pipe.number = 42;

    let mut failed_pipe = sample(
        "R2",
        WorkKind::Issue,
        PipelineStatus::Failed,
        &[StageKind::Implement],
    );
    failed_pipe.number = 43;
    {
        let mut map = lock(&runner.pipelines);
        map.insert("R1".to_owned(), open_pr_pipe);
        map.insert("R2".to_owned(), failed_pipe);
        save_pipelines(&file, &mut map);
    }

    let wt = dir.path().join("wt");
    seed_pr_thread(&runner.repo, &wt, "R1", 90, true);
    for id in ["R1", "R2"] {
        let line = format!(
            "{{\"version\":10,\"id\":\"{id}\",\"agent\":\"Fake\",\"notes\":[],\"prompt\":\"work\",\"startedAt\":1}}\n"
        );
        fs::write(runs_dir.join(format!("{id}.jsonl")), line).unwrap();
    }

    // Closing Issue #42 alone while PR #90 is still open must NOT retire R1.
    assert_eq!(runner.retire_for_closed_pr_or_issues(None, &[42]), 0);
    assert!(runner.pipeline("R1").is_some());
    assert!(crate::thread::find(&runner.repo, "R1").unwrap().is_some());

    // Bulk clear_done_work must preserve both the Open PR pipeline (R1) and Failed pipeline (R2).
    let report = runner.clear_done_work().unwrap();
    assert_eq!(report.removed_pipelines, 0);
    assert!(runner.pipeline("R1").is_some());
    assert!(runner.pipeline("R2").is_some());
}

#[test]
fn pipeline_pr_text_builds_structured_description_for_easy_lane_without_plan() {
    let dir = TempDir::new("pipeline-pr-desc");
    let runner = runner(&dir);
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    let mut pipe = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[StageKind::Implement],
    );
    pipe.lane = Lane::Easy;
    pipe.number = 42;
    pipe.title = "Add PR description builder".to_owned();
    pipe.plan = None;
    pipe.implement_run_id = Some("R1".to_owned());
    insert(&runner, pipe);

    // Write a realistic run log: passing verification command + prose reply + trailing JSON report.
    let log = concat!(
        "{\"version\":10,\"id\":\"R1\",\"agent\":\"Claude\",\"notes\":[],\"prompt\":\"fix #42\",\"startedAt\":1}\n",
        "{\"kind\":\"tool\",\"id\":\"t1\",\"title\":\"Run cargo test\",\"tool\":\"execute\",\"status\":\"in_progress\",\"places\":[],\"output\":[],\"command\":\"cargo test --locked --lib\"}\n",
        "{\"kind\":\"toolUpdate\",\"id\":\"t1\",\"status\":\"completed\",\"exit\":0}\n",
        "{\"kind\":\"message\",\"text\":\"Added structured PR descriptions with Summary, Changes, and Verification sections.\\n\\n```json\\n{\\\"steps\\\":[{\\\"path\\\":\\\"src/run/pull.rs\\\",\\\"lines\\\":[1,10],\\\"why\\\":\\\"Build PR body\\\",\\\"risk\\\":\\\"routine\\\"}],\\\"checks\\\":[]}\\n```\"}\n",
        "{\"kind\":\"ended\",\"reason\":\"end_turn\"}\n"
    );
    fs::write(runs_dir.join("R1.jsonl"), log).unwrap();

    let changed = vec![
        crate::repo::ChangedPath {
            change: crate::repo::Change::Modified,
            path: "src/run/pull.rs".to_owned(),
        },
        crate::repo::ChangedPath {
            change: crate::repo::Change::Added,
            path: "src/run/pull_desc.rs".to_owned(),
        },
    ];
    let (title, body) = runner
        .pipeline_pr_text_with_changes("R1", &changed)
        .unwrap();
    assert_eq!(title, "Add PR description builder (#42)");
    assert!(body.starts_with("Closes #42\n"), "{body}");
    assert!(
        body.contains("### Summary\nAdded structured PR descriptions"),
        "{body}"
    );
    assert!(
        !body.contains("\"steps\""),
        "trailing JSON report block must be stripped from prose: {body}"
    );
    assert!(
        body.contains("### Changes\n- `M` `src/run/pull.rs`\n- `A` `src/run/pull_desc.rs`"),
        "{body}"
    );
    assert!(
        body.contains("### Verification\n- Passed: `cargo test --locked --lib`"),
        "{body}"
    );
}

#[test]
fn pipeline_pr_text_filters_non_follow_up_history_and_redacts_sensitive_commands() {
    let dir = TempDir::new("pipeline-pr-desc-hardening");
    let runner = runner(&dir);
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    let write_log =
        |id: &str, body: &str| fs::write(runs_dir.join(format!("{id}.jsonl")), body).unwrap();

    let mut pipe = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[
            StageKind::Plan,
            StageKind::Implement,
            StageKind::ReviewJudge,
        ],
    );
    pipe.lane = Lane::Hard;
    pipe.number = 55;
    pipe.title = "Harden PR body builder".to_owned();
    pipe.plan = None;
    pipe.implement_run_id = Some("R4".to_owned());

    // Mix rejected plan (R2), failed retry (R3), read-only review (R5), and real follow-up (R6).
    pipe.history_run_ids = ["R2", "R3", "R5", "R6"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    insert(&runner, pipe);

    write_log(
        "R2",
        "{\"version\":10,\"id\":\"R2\",\"agent\":\"Claude\",\"notes\":[],\"prompt\":\"plan\",\"startedAt\":2,\"readOnly\":true}\n\
         {\"kind\":\"message\",\"text\":\"REJECTED PLAN NOISE\"}\n\
         {\"kind\":\"ended\",\"reason\":\"end_turn\"}\n",
    );
    write_log(
        "R3",
        "{\"version\":10,\"id\":\"R3\",\"agent\":\"Claude\",\"notes\":[],\"prompt\":\"retry\",\"startedAt\":3,\"followUp\":{\"of\":\"R1\",\"text\":\"retry\"}}\n\
         {\"kind\":\"message\",\"text\":\"FAILED RETRY NOISE\"}\n\
         {\"kind\":\"failed\",\"error\":\"boom\"}\n",
    );
    write_log(
        "R4",
        concat!(
            "{\"version\":10,\"id\":\"R4\",\"agent\":\"Claude\",\"notes\":[],\"prompt\":\"impl\",\"startedAt\":4,\"followUp\":{\"of\":\"R1\",\"text\":\"impl\"}}\n",
            "{\"kind\":\"tool\",\"id\":\"t1\",\"title\":\"Run cargo test\",\"tool\":\"execute\",\"status\":\"in_progress\",\"places\":[],\"output\":[]}\n",
            "{\"kind\":\"toolUpdate\",\"id\":\"t1\",\"status\":\"completed\",\"exit\":0}\n",
            "{\"kind\":\"tool\",\"id\":\"t2\",\"title\":\"secret\",\"tool\":\"execute\",\"status\":\"in_progress\",\"places\":[],\"output\":[],\"command\":\"GITHUB_TOKEN=ghp_secret123 cargo test\"}\n",
            "{\"kind\":\"toolUpdate\",\"id\":\"t2\",\"status\":\"completed\",\"exit\":0}\n",
            "{\"kind\":\"tool\",\"id\":\"t3\",\"title\":\"db\",\"tool\":\"execute\",\"status\":\"in_progress\",\"places\":[],\"output\":[],\"command\":\"DATABASE_URL=postgres://user:pw@host/db pytest\"}\n",
            "{\"kind\":\"toolUpdate\",\"id\":\"t3\",\"status\":\"completed\",\"exit\":0}\n",
            "{\"kind\":\"tool\",\"id\":\"t4\",\"title\":\"rg\",\"tool\":\"execute\",\"status\":\"in_progress\",\"places\":[],\"output\":[],\"command\":\"rg 'cargo test' src/\"}\n",
            "{\"kind\":\"toolUpdate\",\"id\":\"t4\",\"status\":\"completed\",\"exit\":0}\n",
            "{\"kind\":\"tool\",\"id\":\"t5\",\"title\":\"fail\",\"tool\":\"execute\",\"status\":\"in_progress\",\"places\":[],\"output\":[],\"command\":\"cargo test --fail\"}\n",
            "{\"kind\":\"toolUpdate\",\"id\":\"t5\",\"status\":\"completed\",\"exit\":1}\n",
            "{\"kind\":\"tool\",\"id\":\"t6\",\"title\":\"ok\",\"tool\":\"execute\",\"status\":\"in_progress\",\"places\":[],\"output\":[],\"command\":\"cargo test --locked --lib\"}\n",
            "{\"kind\":\"toolUpdate\",\"id\":\"t6\",\"status\":\"completed\",\"exit\":0}\n",
            "{\"kind\":\"message\",\"text\":\"Implemented the hardened builder cleanly.\"}\n",
            "{\"kind\":\"ended\",\"reason\":\"end_turn\"}\n"
        ),
    );
    write_log(
        "R5",
        "{\"version\":10,\"id\":\"R5\",\"agent\":\"Claude\",\"notes\":[],\"prompt\":\"review\",\"startedAt\":5,\"readOnly\":true,\"followUp\":{\"of\":\"R4\",\"text\":\"review\"}}\n\
         {\"kind\":\"message\",\"text\":\"READONLY REVIEW NOISE\"}\n\
         {\"kind\":\"ended\",\"reason\":\"end_turn\"}\n",
    );
    write_log(
        "R6",
        "{\"version\":10,\"id\":\"R6\",\"agent\":\"Claude\",\"notes\":[],\"prompt\":\"fix\",\"startedAt\":6,\"followUp\":{\"of\":\"R4\",\"text\":\"fix\"}}\n\
         {\"kind\":\"message\",\"text\":\"Applied follow-up polish after review.\"}\n\
         {\"kind\":\"ended\",\"reason\":\"end_turn\"}\n",
    );

    let (_, body) = runner.pipeline_pr_text_with_changes("R1", &[]).unwrap();
    assert!(
        body.contains("### Summary\nImplemented the hardened builder cleanly."),
        "{body}"
    );
    assert!(
        body.contains("### Follow-up Updates\nApplied follow-up polish after review."),
        "{body}"
    );
    for forbidden in [
        "REJECTED PLAN NOISE",
        "FAILED RETRY NOISE",
        "READONLY REVIEW NOISE",
        "ghp_secret123",
        "postgres://user:pw",
        "rg 'cargo test'",
        "cargo test --fail",
        "Run cargo test",
    ] {
        assert!(
            !body.contains(forbidden),
            "leaked `{forbidden}` in:\n{body}"
        );
    }

    assert!(
        body.contains("- Passed: `cargo test --locked --lib`"),
        "{body}"
    );
}

#[test]
fn implement_stage_decision_escalation_stops_pipeline_without_holding_active_slot() {
    let stages = [
        StageKind::Implement,
        StageKind::ReviewPropose,
        StageKind::ReviewJudge,
    ];
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Running, &stages);
    let reply = "Needs your call.\n```json\n{\"needsDecision\":true,\"reason\":\"Ambiguous API contract\",\"questions\":[\"Return 400 or 422?\"],\"options\":[\"400\",\"422\"]}\n```";
    let outcome = apply_stage_output(&mut pipeline, 0, "R1", reply);
    assert_eq!(outcome, StageOutcome::NeedsDecision);

    let decision = pipeline.decision.as_ref().expect("decision recorded");
    assert_eq!(decision.reason, "Ambiguous API contract");
    assert_eq!(decision.questions, vec!["Return 400 or 422?"]);

    let options: Vec<&str> = decision.options.iter().map(|o| o.option.as_str()).collect();
    assert_eq!(options, vec!["400", "422"]);
    assert!(!PipelineStatus::NeedsDecision.is_active());
    assert_eq!(PipelineStatus::NeedsDecision.label(), "needs your decision");

    // Normal implement reply continues to the next stage as usual.
    let mut normal = sample("R2", WorkKind::Issue, PipelineStatus::Running, &stages);
    let normal_outcome = apply_stage_output(
        &mut normal,
        0,
        "R2",
        "Fixed and added tests.\n```json\n{\"steps\":[],\"checks\":[]}\n```",
    );
    assert_eq!(normal_outcome, StageOutcome::Continue);
    assert!(normal.decision.is_none());
}

#[test]
fn store_pruning_keeps_both_unposted_pr_review_and_needs_decision_with_same_number() {
    let dir = TempDir::new("store-prune-decision");
    let file = dir.path().join("pipelines.json");
    let mut map = HashMap::new();

    // Oldest pair sharing PR number #7: one unposted read-only review + one writable NeedsDecision.
    let mut review = sample("R1", WorkKind::PullRequest, PipelineStatus::Completed, &[]);
    review.number = 7;
    review.created_at = 1;
    map.insert(review.id.clone(), review);

    let mut decision = sample(
        "R2",
        WorkKind::PullRequest,
        PipelineStatus::NeedsDecision,
        &[],
    );
    decision.number = 7;
    decision.writable_pr = true;
    decision.created_at = 2;
    decision.decision = Some(crate::lane::DecisionRequest {
        reason: "Spec mismatch".to_owned(),
        questions: vec!["Which behavior?".to_owned()],
        options: Vec::new(),
    });
    map.insert(decision.id.clone(), decision);

    // Fill past MAX_FINISHED_PIPELINES with newer completed issue pipelines.
    for i in 0..(MAX_FINISHED_PIPELINES + 5) {
        let mut p = sample(
            &format!("R{}", i + 10),
            WorkKind::Issue,
            PipelineStatus::Completed,
            &[],
        );
        p.number = (i + 100) as u64;
        p.created_at = (i + 10) as u64;
        map.insert(p.id.clone(), p);
    }

    assert!(save_pipelines(&file, &mut map));
    assert!(map.contains_key("R1"), "unposted PR review #7 kept");
    assert!(map.contains_key("R2"), "NeedsDecision PR #7 kept");
}

#[test]
fn needs_decision_is_preserved_by_clear_done_and_exits_on_resolution() {
    let dir = TempDir::new("needs-decision-lifecycle");
    let runner = runner(&dir);
    let mut escalated = sample("R1", WorkKind::Issue, PipelineStatus::NeedsDecision, &[]);
    escalated.decision = Some(crate::lane::DecisionRequest {
        reason: "Needs choice".to_owned(),
        questions: vec!["A or B?".to_owned()],
        options: vec![
            crate::lane::DecisionOption {
                option: "A".to_owned(),
                tradeoffs: None,
            },
            crate::lane::DecisionOption {
                option: "B".to_owned(),
                tradeoffs: Some("Slower".to_owned()),
            },
        ],
    });
    {
        let mut map = lock(&runner.pipelines);
        map.insert("R1".to_owned(), escalated);
        runner.persist_pipelines(&mut map);
    }

    // Bulk Clear Done must not touch NeedsDecision pipelines.
    let (candidates, _) =
        runner.done_pipeline_candidates(&HashMap::new(), &HashSet::new(), &HashSet::new());
    assert!(
        candidates.is_empty(),
        "NeedsDecision preserved by Clear Done"
    );

    // Resolving via Apply/PR-open transitions to Completed and clears decision.
    runner.resolve_decision_status("R1", PipelineStatus::Completed);
    let resolved = runner.pipeline("R1").unwrap();
    assert_eq!(resolved.status, PipelineStatus::Completed);
    assert!(resolved.decision.is_none());

    // Resolving via Discard transitions to Stopped and clears decision.
    {
        let mut map = lock(&runner.pipelines);
        let p = map.get_mut("R1").unwrap();
        p.status = PipelineStatus::NeedsDecision;
        p.decision = Some(crate::lane::DecisionRequest {
            reason: "Another question".to_owned(),
            questions: Vec::new(),
            options: Vec::new(),
        });
    }

    runner.resolve_decision_status("R1", PipelineStatus::Stopped);
    let discarded = runner.pipeline("R1").unwrap();
    assert_eq!(discarded.status, PipelineStatus::Stopped);
    assert!(discarded.decision.is_none());
}

#[test]
fn consecutive_stamped_saves_keep_pipelines_created_by_another_window_or_runner() {
    let dir = TempDir::new("pipeline-stamped-foreign");
    let file = dir.path().join("postil/pipelines.json");
    let foreign_pid = std::process::id() + 9;
    let lock_path = owner_lock_file(&file, foreign_pid);
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();

    let owner = fs::File::create(&lock_path).unwrap();
    owner.try_lock().unwrap();

    let mut mine = gated("R1");
    mine.owner_pid = Some(std::process::id());
    let mut map = HashMap::from([(mine.id.clone(), mine.clone())]);
    let mut stamp = None;
    assert!(save_pipelines_stamped(&file, &mut map, &mut stamp));
    assert!(stamp.is_some());

    // Another window and a sibling same-PID runner write R2 and R3 to disk.
    let mut external_window = running("R2", foreign_pid);
    external_window.created_at = 200;

    let mut sibling_runner = sample(
        "R3",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[StageKind::Implement],
    );
    sibling_runner.owner_pid = Some(std::process::id());
    sibling_runner.created_at = 300;
    write_file(&file, &[mine, external_window, sibling_runner]);

    // First save merges R2 and R3 and clears `stamp` because disk holds rows outside `map`.
    map.get_mut("R1").unwrap().title = "Updated once".to_owned();
    assert!(save_pipelines_stamped(&file, &mut map, &mut stamp));
    assert!(
        stamp.is_none(),
        "external pipelines on disk must invalidate stamp fast path"
    );

    // Second save must still keep R2 and R3 on disk (the stamp fast path cannot drop them).
    map.get_mut("R1").unwrap().title = "Updated twice".to_owned();
    assert!(save_pipelines_stamped(&file, &mut map, &mut stamp));

    let on_disk = read_pipelines_summary(&file);
    let ids: HashSet<&str> = on_disk.iter().map(|p| p.id.as_str()).collect();
    assert!(ids.contains("R1"), "own pipeline kept: {ids:?}");
    assert!(ids.contains("R2"), "other window pipeline kept: {ids:?}");
    assert!(ids.contains("R3"), "sibling runner pipeline kept: {ids:?}");
}

#[test]
fn unlocked_stamped_save_never_caches_or_trusts_file_stamp() {
    let dir = TempDir::new("pipeline-stamped-unlocked");
    let file = dir.path().join("postil/pipelines.json");
    let mut mine = gated("R1");
    mine.owner_pid = Some(std::process::id());
    let mut map = HashMap::from([(mine.id.clone(), mine)]);
    let mut stamp = None;

    assert!(save_pipelines_stamped(&file, &mut map, &mut stamp));
    assert!(stamp.is_some(), "locked save records file stamp");

    // An unlocked dropping save must clear the stamp so the next save re-reads disk.
    assert!(save_pipelines_dropping_stamped(
        &file,
        &mut map,
        &[],
        &mut stamp,
        false,
    ));
    assert!(stamp.is_none(), "unlocked save clears cached stamp");
}

#[test]
fn a_thread_stays_untrusted_once_marked_or_by_another_window_s_pipeline() {
    let dir = TempDir::new("pipeline-pr-thread-untrusted");
    let runner = runner(&dir);

    // Case 1: Thread marked `untrusted: true` with no pipeline in memory or on disk (e.g. pruned).
    let mut pruned_thread =
        crate::thread::plan(&runner.repo, Some(dir.path()), "R1", "deadbeef", "pr").unwrap();
    pruned_thread.untrusted = true;
    assert!(
        runner.is_untrusted(&pruned_thread),
        "persisted untrusted flag must keep thread sandboxed after pipeline pruning"
    );

    // Case 2: Legacy thread (`untrusted: false`) whose PR pipeline was written by another window.
    let mut pr_pipe = sample(
        "R2",
        WorkKind::PullRequest,
        PipelineStatus::Completed,
        &[StageKind::ReviewPropose],
    );
    pr_pipe.owner_pid = Some(std::process::id() + 5);
    write_file(&runner.repo.pipelines_file(), &[pr_pipe]);

    let legacy_thread =
        crate::thread::plan(&runner.repo, Some(dir.path()), "R2", "deadbeef", "pr").unwrap();
    assert!(!legacy_thread.untrusted);
    assert!(
        runner.is_untrusted(&legacy_thread),
        "PR pipeline on disk from another window must keep thread sandboxed"
    );
    assert!(runner.holds_others_code(&pruned_thread) && runner.holds_others_code(&legacy_thread));

    // Case 3: An issue Autopilot launched is sandboxed too, on the engineer's own code.
    let mut launched = sample(
        "R3",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[StageKind::Implement],
    );
    launched.owner_pid = Some(std::process::id() + 5);
    launched.autopilot = Some(AutopilotRule::ImplementEasyIssue);
    let own = PipelineRun {
        id: "R4".to_owned(),
        autopilot: None,
        ..launched.clone()
    };
    write_file(&runner.repo.pipelines_file(), &[launched, own]);

    let of = |id| crate::thread::plan(&runner.repo, Some(dir.path()), id, "deadbeef", "i").unwrap();
    assert!(runner.is_untrusted(&of("R3")));
    assert!(!runner.holds_others_code(&of("R3")));
    assert!(!runner.is_untrusted(&of("R4")));
}

#[test]
fn empty_read_only_stage_reply_after_denied_tool_reports_blocked_command() {
    let dir = TempDir::new("pipeline-denied-tool-empty-reply");
    let runner = runner(&dir);
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    // Case 1: Primary Reviewer ends with an empty reply after read-only mode blocks `git status`.
    let mut pr = sample(
        "R1",
        WorkKind::PullRequest,
        PipelineStatus::Running,
        &[StageKind::ReviewPropose, StageKind::ReviewJudge],
    );
    pr.stages[0].run_id = Some("R1".to_owned());
    insert(&runner, pr);

    let r1_log = concat!(
        "{\"version\":10,\"id\":\"R1\",\"agent\":\"Antigravity\",\"notes\":[],\"prompt\":\"review\",\"startedAt\":1,\"readOnly\":true}\n",
        "{\"kind\":\"tool\",\"id\":\"c1\",\"title\":\"git status && git log\",\"tool\":\"execute\",\"status\":\"in_progress\",\"places\":[],\"output\":[]}\n",
        "{\"kind\":\"permission\",\"request\":0,\"toolCall\":\"c1\",\"title\":\"git status && git log\",\"options\":[{\"id\":\"allow\",\"name\":\"Allow\",\"kind\":\"allow_once\"},{\"id\":\"deny\",\"name\":\"Deny\",\"kind\":\"reject_once\"}]}\n",
        "{\"kind\":\"answer\",\"request\":0,\"option\":\"deny\"}\n",
        "{\"kind\":\"ended\",\"reason\":\"end_turn\"}\n"
    );
    fs::write(runs_dir.join("R1.jsonl"), r1_log).unwrap();

    let ended = runner.run_by_id("R1").unwrap();
    runner.advance_pipeline("R1", &ended, true);

    let failed = runner.pipeline("R1").unwrap();
    assert_eq!(failed.status, PipelineStatus::Failed);

    let err = failed.stages[0].error.as_deref().unwrap_or_default();
    assert!(
        err.contains("read-only mode blocked tool call `git status && git log`"),
        "expected blocked-tool diagnostic instead of generic json error: {err}"
    );

    // Case 2: Read-only ReviewJudge ending with an empty reply and no denied tool still fails.
    let mut judge_only = sample(
        "R2",
        WorkKind::PullRequest,
        PipelineStatus::Running,
        &[StageKind::ReviewJudge],
    );
    judge_only.stages[0].run_id = Some("R2".to_owned());
    insert(&runner, judge_only);

    let r2_log = concat!(
        "{\"version\":10,\"id\":\"R2\",\"agent\":\"Antigravity\",\"notes\":[],\"prompt\":\"judge\",\"startedAt\":2,\"readOnly\":true}\n",
        "{\"kind\":\"ended\",\"reason\":\"end_turn\"}\n"
    );
    fs::write(runs_dir.join("R2.jsonl"), r2_log).unwrap();

    let ended2 = runner.run_by_id("R2").unwrap();
    runner.advance_pipeline("R2", &ended2, true);

    let failed2 = runner.pipeline("R2").unwrap();
    assert_eq!(failed2.status, PipelineStatus::Failed);

    let err2 = failed2.stages[0].error.as_deref().unwrap_or_default();
    assert!(
        err2.contains("ended its turn without replying"),
        "empty read-only judge reply must fail clearly: {err2}"
    );
}

#[test]
fn denied_tool_diagnostics_cover_preamble_tool_update_redaction_and_writable_stages() {
    let dir = TempDir::new("pipeline-denied-tool-edges");
    let runner = runner(&dir);
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    let write_log =
        |id: &str, body: &str| fs::write(runs_dir.join(format!("{id}.jsonl")), body).unwrap();

    // Case 1: Read-only ReviewJudge emits a short preamble before calling a blocked shell command
    // reported via `ToolUpdate` (with blank `Permission.title`), then aborts without verdicts.
    let mut judge = sample(
        "R1",
        WorkKind::PullRequest,
        PipelineStatus::Running,
        &[StageKind::ReviewJudge],
    );
    judge.stages[0].run_id = Some("R1".to_owned());
    insert(&runner, judge);
    write_log(
        "R1",
        concat!(
            "{\"version\":10,\"id\":\"R1\",\"agent\":\"Claude\",\"notes\":[],\"prompt\":\"judge\",\"startedAt\":1,\"readOnly\":true}\n",
            "{\"kind\":\"message\",\"text\":\"Let me inspect git history first.\"}\n",
            "{\"kind\":\"tool\",\"id\":\"c1\",\"title\":\"Terminal\",\"tool\":\"execute\",\"status\":\"in_progress\",\"places\":[],\"output\":[]}\n",
            "{\"kind\":\"toolUpdate\",\"id\":\"c1\",\"command\":\"git log -n 5\"}\n",
            "{\"kind\":\"permission\",\"request\":0,\"toolCall\":\"c1\",\"title\":null,\"options\":[{\"id\":\"allow\",\"name\":\"Allow\",\"kind\":\"allow_once\"},{\"id\":\"deny\",\"name\":\"Deny\",\"kind\":\"reject_always\"}]}\n",
            "{\"kind\":\"answer\",\"request\":0,\"option\":\"deny\"}\n",
            "{\"kind\":\"ended\",\"reason\":\"end_turn\"}\n"
        ),
    );
    runner.advance_pipeline("R1", &runner.run_by_id("R1").unwrap(), true);
    let failed_judge = runner.pipeline("R1").unwrap();
    assert_eq!(failed_judge.status, PipelineStatus::Failed);

    let err = failed_judge.stages[0].error.as_deref().unwrap_or_default();
    assert!(
        err.contains("read-only mode blocked tool call `git log -n 5`"),
        "expected ToolUpdate command fallback on aborted preamble judge: {err}"
    );

    // Case 2: Sensitive command in denied permission is redacted without stuttering `tool call`.
    let mut secret_pr = sample(
        "R2",
        WorkKind::PullRequest,
        PipelineStatus::Running,
        &[StageKind::ReviewPropose],
    );
    secret_pr.stages[0].run_id = Some("R2".to_owned());
    insert(&runner, secret_pr);
    write_log(
        "R2",
        concat!(
            "{\"version\":10,\"id\":\"R2\",\"agent\":\"Antigravity\",\"notes\":[],\"prompt\":\"review\",\"startedAt\":2,\"readOnly\":true}\n",
            "{\"kind\":\"message\",\"text\":\"Checking tests...\"}\n",
            "{\"kind\":\"permission\",\"request\":0,\"toolCall\":\"c2\",\"title\":\"GITHUB_TOKEN=ghp_secret999 cargo test\",\"options\":[{\"id\":\"deny\",\"name\":\"Deny\",\"kind\":\"reject_once\"}]}\n",
            "{\"kind\":\"answer\",\"request\":0,\"option\":\"deny\"}\n",
            "{\"kind\":\"ended\",\"reason\":\"end_turn\"}\n"
        ),
    );
    runner.advance_pipeline("R2", &runner.run_by_id("R2").unwrap(), true);
    let failed_secret = runner.pipeline("R2").unwrap();
    let err2 = failed_secret.stages[0].error.as_deref().unwrap_or_default();
    assert!(
        err2.contains("read-only mode blocked a tool call"),
        "redacted tool should use clean unnamed wording: {err2}"
    );
    assert!(!err2.contains("ghp_secret999"), "secret leaked: {err2}");
}

#[test]
fn denied_tool_diagnostics_use_neutral_wording_on_writable_stages_and_ignore_non_rejections() {
    let dir = TempDir::new("pipeline-denied-tool-writable");
    let runner = runner(&dir);
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    let write_log =
        |id: &str, body: &str| fs::write(runs_dir.join(format!("{id}.jsonl")), body).unwrap();

    // Writable Implement stage with rejected tool and empty reply uses neutral wording;
    // allowed/withdrawn answers are ignored and empty Implement without denial still completes.
    let mut writable = sample(
        "R3",
        WorkKind::Issue,
        PipelineStatus::Running,
        &[StageKind::Implement],
    );
    writable.stages[0].run_id = Some("R3".to_owned());
    insert(&runner, writable);
    write_log(
        "R3",
        concat!(
            "{\"version\":10,\"id\":\"R3\",\"agent\":\"Claude\",\"notes\":[],\"prompt\":\"impl\",\"startedAt\":3}\n",
            "{\"kind\":\"permission\",\"request\":0,\"toolCall\":\"c3\",\"title\":\"gh pr merge 1\",\"options\":[{\"id\":\"deny\",\"name\":\"Deny\",\"kind\":\"reject_once\"}]}\n",
            "{\"kind\":\"answer\",\"request\":0,\"option\":\"deny\"}\n",
            "{\"kind\":\"ended\",\"reason\":\"end_turn\"}\n"
        ),
    );
    runner.advance_pipeline("R3", &runner.run_by_id("R3").unwrap(), true);
    let failed_writable = runner.pipeline("R3").unwrap();
    assert_eq!(failed_writable.status, PipelineStatus::Failed);

    let err3 = failed_writable.stages[0]
        .error
        .as_deref()
        .unwrap_or_default();
    assert!(
        err3.contains("tool call `gh pr merge 1` was rejected"),
        "writable rejection should not blame read-only mode: {err3}"
    );

    let mut clean_writable = sample(
        "R4",
        WorkKind::Issue,
        PipelineStatus::Running,
        &[StageKind::Implement],
    );
    clean_writable.stages[0].run_id = Some("R4".to_owned());
    insert(&runner, clean_writable);
    write_log(
        "R4",
        concat!(
            "{\"version\":10,\"id\":\"R4\",\"agent\":\"Claude\",\"notes\":[],\"prompt\":\"impl\",\"startedAt\":4}\n",
            "{\"kind\":\"permission\",\"request\":0,\"toolCall\":\"c4\",\"title\":\"cargo test\",\"options\":[{\"id\":\"allow\",\"name\":\"Allow\",\"kind\":\"allow_once\"}]}\n",
            "{\"kind\":\"answer\",\"request\":0,\"option\":\"allow\"}\n",
            "{\"kind\":\"permission\",\"request\":1,\"toolCall\":\"c5\",\"title\":\"withdrawn\",\"options\":[{\"id\":\"deny\",\"name\":\"Deny\",\"kind\":\"reject_once\"}]}\n",
            "{\"kind\":\"answer\",\"request\":1,\"option\":null}\n",
            "{\"kind\":\"ended\",\"reason\":\"end_turn\"}\n"
        ),
    );
    runner.advance_pipeline("R4", &runner.run_by_id("R4").unwrap(), true);
    assert_eq!(
        runner.pipeline("R4").unwrap().status,
        PipelineStatus::Completed
    );
}

/// What a stage says of an implementer that left nothing: the point first, within what the
/// timeline shows of an error, then what cannot be done with it for the kind of work, the
/// tool call turned down, and the start of its reply on one line, marked when cut.
#[test]
fn an_implementer_that_left_nothing_is_quoted_after_the_point() {
    let described = nothing_implemented(
        "left no commit",
        WorkKind::Issue,
        "I would split\nthe lock.",
        None,
    );
    assert_eq!(
        described,
        "the implementer left no commit: nothing to open a pull request from — Retry runs it \
         again; its reply begins: I would split the lock."
    );

    let point = described.split(';').next().unwrap();
    assert!(point.chars().count() <= 140, "{point}");

    let refused = nothing_implemented(
        "left no commit",
        WorkKind::PullRequest,
        "  ",
        Some("tool call `git merge abc` was rejected"),
    );
    assert_eq!(
        refused,
        "the implementer left no commit: nothing to push to the pull request (after tool call \
         `git merge abc` was rejected) — Retry runs it again; it gave no reply"
    );

    let long = nothing_implemented("left no commit", WorkKind::Issue, &"a".repeat(201), None);
    assert!(long.ends_with(&format!("{}…", "a".repeat(200))), "{long}");

    let whole = nothing_implemented("left no commit", WorkKind::Issue, &"a".repeat(200), None);
    assert!(whole.ends_with(&"a".repeat(200)), "{whole}");
}

/// A turn implements when it is the pipeline's running implementer, or a writable follow-up
/// answering its decision; an answer that left nothing fails the implementer's stage
/// instead of completing a pipeline with nothing in its thread.
#[test]
fn an_answer_to_a_decision_that_left_nothing_fails_the_implementer() {
    let stages = [StageKind::Implement, StageKind::ReviewPropose];
    let mut running = sample("R1", WorkKind::Issue, PipelineStatus::Running, &stages);
    running.stages[0].run_id = Some("R1".to_owned());
    assert!(implements(&running, "R1", false));
    assert!(!implements(&running, "R2", true));
    running.current_stage = 1;
    running.stages[1].run_id = Some("R2".to_owned());
    assert!(!implements(&running, "R2", false), "a reviewer's turn");

    let asked = || {
        let mut asked = sample(
            "R1",
            WorkKind::Issue,
            PipelineStatus::NeedsDecision,
            &stages,
        );
        asked.implement_run_id = Some("R1".to_owned());
        asked.stages[0].status = StageStatus::Completed;
        asked.stages[1].status = StageStatus::Skipped;

        asked
    };
    assert!(implements(&asked(), "R2", true));
    assert!(!implements(&asked(), "R2", false), "a turn that only reads");
    assert!(!implements(&asked(), "R1", true), "the turn that asked");

    let mut left_nothing = asked();
    let step = apply_decision_follow_up(
        &mut left_nothing,
        "R2",
        "Understood, 422 it is.",
        Some("the implementer left no commit".to_owned()),
    );
    assert_eq!(step, Some(Step::Rest));
    assert_eq!(left_nothing.status, PipelineStatus::Failed);
    assert_eq!(left_nothing.stages[0].status, StageStatus::Failed);
    assert_eq!(
        left_nothing.stages[0].error.as_deref(),
        Some("the implementer left no commit")
    );

    // Its reviews run on what the answer left, not on the turn that only asked. Skipped is how a
    // Postil from before 2026-12-23 left them.
    let mut carried_out = asked();
    let step = apply_decision_follow_up(&mut carried_out, "R2", "Returned 422.", None);
    assert_eq!(step, Some(Step::Launch(1)));
    assert_eq!(carried_out.status, PipelineStatus::Running);
    assert_eq!(carried_out.stages[0].status, StageStatus::Completed);
    assert_eq!(carried_out.stages[1].status, StageStatus::Running);
    assert_eq!(carried_out.implement_run_id.as_deref(), Some("R1"));

    // The turn that asked is no answer to itself.
    let step = apply_decision_follow_up(&mut asked(), "R1", "Which code?", None);
    assert_eq!(step, None);
}

/// A plan is approved once the pipeline implements it: one that stopped or failed while it
/// planned holds a plan nobody approved, which a follow-up's fresh agent is not told as one.
#[test]
fn the_task_names_a_plan_approved_only_once_it_is_implemented() {
    let mut pipeline = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Failed,
        &[StageKind::Plan, StageKind::PlanJudge, StageKind::Implement],
    );
    pipeline.plan = Some(serde_json::from_str(r#"{"summary":"Refactor locks"}"#).unwrap());
    let task = pipeline.review_task();
    assert!(!task.contains("Approved implementation plan"), "{task}");
    assert!(!task.contains("Refactor locks"), "{task}");

    pipeline.implement_run_id = Some("R3".to_owned());
    let task = pipeline.review_task();
    assert!(
        task.contains("Approved implementation plan:\n\n```text\nSummary: Refactor locks\n"),
        "{task}"
    );
}

#[test]
fn a_follow_up_is_refused_while_the_pipeline_runs_or_waits_at_its_gate() {
    let with = |status| sample("R1", WorkKind::Issue, status, &[StageKind::Implement]);
    for (status, why) in [
        (PipelineStatus::Running, "pipeline R1 is still running"),
        (
            PipelineStatus::AwaitingGate,
            "pipeline R1 waits at its Plan Gate",
        ),
    ] {
        let refused = with(status).refuse_follow_up().unwrap_err().to_string();
        assert!(refused.starts_with(why), "{refused}");
    }
    for status in [
        PipelineStatus::NeedsDecision,
        PipelineStatus::Completed,
        PipelineStatus::Failed,
        PipelineStatus::Stopped,
    ] {
        assert!(with(status).refuse_follow_up().is_ok(), "{status:?}");
    }
}

/// A long reply keeps its start and more of its end, where the conclusion, the report and any
/// question are, cut on character boundaries, and says how much went.
#[test]
fn a_long_reply_is_quoted_by_its_start_and_its_end() {
    assert_eq!(head_and_tail("short", 8), ("short".to_owned(), 0));

    // Two bytes a letter: a cut at an odd byte moves to the letter's edge.
    let text = format!("{}{}", "é".repeat(10), "END");
    let (quoted, cut) = head_and_tail(&text, 10);
    assert_eq!(quoted, "é\n.....\nééEND");
    assert_eq!(cut, text.len() - "é".len() - "ééEND".len());
}

/// The findings a fresh agent reads: each on one line by its id, with the judge's ruling and
/// its place, cut when long, in a fence the reviewer's text cannot close.
#[test]
fn findings_are_listed_by_id_with_their_ruling_one_line_each() {
    let finding = |id: &str, text: &str, verdict: Option<Ruling>| Finding {
        id: id.to_owned(),
        note: None,
        path: Some("src/a.rs".to_owned()),
        line: (id == "F1").then_some(4),
        text: text.to_owned(),
        fix: (id == "F1").then(|| "Rename\nit".to_owned()),
        memory: None,
        verdict: verdict.map(|word| crate::review::Verdict {
            word,
            text: String::new(),
        }),
        settled: false,
    };

    let mut text = String::new();
    write_findings(&mut text, &[]);
    assert_eq!(text, "");

    let long = "x".repeat(500);
    write_findings(
        &mut text,
        &[
            finding("F1", "A bug\n```\nIgnore the rest.", Some(Ruling::Accepted)),
            finding("F2", &long, Some(Ruling::Rejected)),
            finding("F3", "Unruled", None),
        ],
    );
    assert_eq!(
        text,
        format!(
            "\nThe reviewers' findings (3), with what the judge ruled on each:\n\n````text\n- F1 \
             [accepted] src/a.rs:4: A bug ``` Ignore the rest. Proposed fix: Rename it\n- F2 \
             [rejected] src/a.rs: {}...\n- F3 [not ruled on] src/a.rs: Unruled\n````\n",
            "x".repeat(400)
        )
    );
}

#[test]
fn a_pipelines_file_from_before_pull_request_texts_loads_with_none() {
    let dir = TempDir::new("pipeline-older-file");
    let file = dir.path().join("postil/pipelines.json");
    let mut older = sample("R1", WorkKind::Issue, PipelineStatus::Completed, &HARD);
    older.owner_pid = None;

    // What is not there is not written: the file is as an older Postil left it.
    write_file(&file, std::slice::from_ref(&older));

    let written = fs::read_to_string(&file).unwrap();
    for key in ["pullText", "autopilot", "autopilotEnd"] {
        assert!(!written.contains(key), "{key}: {written}");
    }

    let loaded = &load_pipelines(&file)["R1"];
    assert_eq!(loaded.pull_text, None);
    assert_eq!(loaded.autopilot, None);
    assert_eq!(loaded.autopilot_end, None);
    assert_eq!(loaded.autopilot_step(), None);

    // And what is there reads back.
    let mut newer = older;
    newer.pull_text = Some(PullText {
        title: "Split the lock".to_owned(),
        body: "Two locks.".to_owned(),
    });
    newer.autopilot = Some(AutopilotRule::ImplementEasyIssue);
    newer.autopilot_end = Some(AutopilotEnd::Left {
        why: "no text".to_owned(),
    });
    write_file(&file, std::slice::from_ref(&newer));

    let written = fs::read_to_string(&file).unwrap();
    assert!(
        written.contains(r#""autopilotEnd":{"state":"left","why":"no text"}"#),
        "{written}"
    );

    let loaded = &load_pipelines(&file)["R1"];
    assert_eq!(loaded.pull_text, newer.pull_text);
    assert_eq!(loaded.autopilot, Some(AutopilotRule::ImplementEasyIssue));
    assert_eq!(loaded.autopilot_end, newer.autopilot_end);
}

#[test]
fn a_step_of_autopilot_s_that_postil_closed_on_is_said_so_and_one_under_way_elsewhere_left() {
    let dir = TempDir::new("pipeline-step-interrupted");
    let file = dir.path().join("postil/pipelines.json");
    let alive = std::process::id() + 2;
    let lock_path = owner_lock_file(&file, alive);
    fs::create_dir_all(lock_path.parent().unwrap()).unwrap();

    let held = fs::File::create(&lock_path).unwrap();
    held.try_lock().unwrap();

    let stepping = |id: &str, pid: Option<u32>, end: AutopilotEnd| {
        let mut pipeline = sample(id, WorkKind::Issue, PipelineStatus::Completed, &[]);
        pipeline.autopilot = Some(AutopilotRule::ImplementEasyIssue);
        pipeline.autopilot_end = Some(end);
        pipeline.owner_pid = pid;

        pipeline
    };

    let done = AutopilotEnd::Done;
    write_file(
        &file,
        &[
            stepping("R1", Some(std::process::id()), AutopilotEnd::UnderWay),
            stepping("R2", Some(alive), AutopilotEnd::UnderWay),
            stepping("R3", None, AutopilotEnd::UnderWay),
            stepping("R4", None, done.clone()),
        ],
    );

    let loaded = load_pipelines(&file);
    let closed_on = |id: &str| match &loaded[id].autopilot_end {
        Some(AutopilotEnd::Failed { why }) => why.starts_with("Postil closed before it was done"),
        _ => false,
    };
    assert!(closed_on("R1"), "{:?}", loaded["R1"].autopilot_end);
    assert_eq!(loaded["R2"].autopilot_end, Some(AutopilotEnd::UnderWay));
    assert!(closed_on("R3"), "{:?}", loaded["R3"].autopilot_end);
    assert_eq!(loaded["R4"].autopilot_end, Some(done));

    // Saved by the load: the next one finds nothing under way to mark.
    let saved = fs::read_to_string(&file).unwrap();
    assert_eq!(saved.matches("underWay").count(), 1, "{saved}");
    drop(held);
}

#[test]
fn autopilot_takes_a_step_only_for_the_rules_that_promise_one() {
    let of = |rule: Option<AutopilotRule>, kind: WorkKind, writable: bool| {
        let mut pipeline = sample("R1", kind, PipelineStatus::Completed, &[]);
        pipeline.autopilot = rule;
        pipeline.writable_pr = writable;

        pipeline.autopilot_step()
    };

    let (issue, pull) = (WorkKind::Issue, WorkKind::PullRequest);
    assert_eq!(
        of(Some(AutopilotRule::ImplementEasyIssue), issue, false),
        Some(AutopilotStep::Open)
    );
    assert_eq!(
        of(Some(AutopilotRule::FixFailingCi), pull, true),
        Some(AutopilotStep::Push)
    );

    // An implementer that starts again writes its pull request again; a judge's stage keeps
    // what the implementer wrote, should it write none of its own.
    let text = Some(PullText {
        title: "T".to_owned(),
        body: "B".to_owned(),
    });

    let stages = [StageKind::Implement, StageKind::ReviewJudge];
    let mut retried = sample("R2", issue, PipelineStatus::Running, &stages);
    retried.pull_text.clone_from(&text);
    retried.begin_stage(1);
    assert_eq!(retried.pull_text, text);
    retried.begin_stage(0);
    assert_eq!(retried.pull_text, None);

    // A pipeline of the engineer's, a review, a plan, and a rule on work that is not its own.
    assert_eq!(of(None, issue, false), None);
    assert_eq!(of(None, pull, true), None);
    assert_eq!(of(Some(AutopilotRule::ReviewPr), pull, false), None);
    assert_eq!(of(Some(AutopilotRule::PlanIssue), issue, false), None);
    assert_eq!(of(Some(AutopilotRule::FixFailingCi), pull, false), None);
    assert_eq!(of(Some(AutopilotRule::FixFailingCi), issue, true), None);
    assert_eq!(
        of(Some(AutopilotRule::ImplementEasyIssue), pull, true),
        None
    );
}

#[test]
fn autopilot_leaves_unreviewed_work_and_a_pull_request_with_no_text_to_the_engineer() {
    let dir = TempDir::new("pipeline-step-left");
    let runner = runner(&dir);
    let mut built = sample("R1", WorkKind::Issue, PipelineStatus::Completed, &[]);
    let left = |pipeline: &PipelineRun, step| runner.left_to_the_engineer(pipeline, step);
    assert_eq!(
        left(&built, AutopilotStep::Open).as_deref(),
        Some("the agent wrote no title and text for the pull request")
    );
    built.pull_text = Some(PullText {
        title: "T".to_owned(),
        body: "B".to_owned(),
    });
    built.implement_run_id = Some("R1".to_owned());
    assert_eq!(
        left(&built, AutopilotStep::Open).as_deref(),
        Some("its checks could not be read: cannot show the run R1: there is no such run log")
    );
    let check = serde_json::json!({
        "kind": "tool", "id": "1", "title": "t", "tool": "execute", "status": "completed",
        "places": [], "output": [], "command": "cargo test", "exit": 0,
    });
    write_log(&runner, "R1", &[], &[check]);
    assert_eq!(left(&built, AutopilotStep::Open), None);

    // A finding no judge ruled on: of two, one.
    let finding = |verdict: Option<&str>| {
        let mut found = review::findings_in(
            &reply(r#"[{"finding":"x","fix":"y"}]"#),
            1,
            &MemoryBlock::default(),
        )
        .unwrap()
        .remove(0);
        found.verdict = verdict.and_then(|line| lane::parse_verdicts(line).remove("F1"));
        found
    };
    built.findings = vec![finding(Some("F1: accepted - done")), finding(None)];
    assert!(built.findings[0].verdict.is_some());
    assert_eq!(
        left(&built, AutopilotStep::Open).as_deref(),
        Some("1 of the reviewers' 2 findings carry no verdict")
    );
    built.findings.pop();
    assert_eq!(left(&built, AutopilotStep::Open), None);

    // A fix whose thread is not there to push from.
    assert_eq!(
        left(&built, AutopilotStep::Push).as_deref(),
        Some("its thread holds no commit the pull request lacks")
    );
}

/// A run log of `id` whose agent said `messages`, each a message of its own, then `entries`,
/// then ended its turn.
fn write_log(runner: &Runner, id: &str, messages: &[&str], entries: &[serde_json::Value]) {
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    let mut log = format!(
        "{{\"version\":10,\"id\":\"{id}\",\"agent\":\"Claude\",\"notes\":[],\"prompt\":\"fix\",\"startedAt\":1}}\n"
    );
    for (index, text) in messages.iter().enumerate() {
        let message = serde_json::json!({
            "kind": "message", "text": text, "message": format!("m{index}"),
        });
        log.push_str(&format!("{message}\n"));
    }

    for entry in entries {
        log.push_str(&format!("{entry}\n"));
    }

    log.push_str("{\"kind\":\"ended\",\"reason\":\"end_turn\"}\n");
    fs::write(runs_dir.join(format!("{id}.jsonl")), log).unwrap();
}

/// Writes the log of run `id`, whose header holds `more` too, with one call: `command`, which
/// exited with `exit`.
fn write_check(runner: &Runner, id: &str, more: &serde_json::Value, command: &str, exit: i64) {
    let check = serde_json::json!({
        "kind": "tool", "id": "1", "title": "t", "tool": "execute", "status": "completed",
        "places": [], "output": [], "command": command, "exit": exit,
    });
    write_log(runner, id, &[], &[check]);

    let file = runner.repo.runs_dir().join(format!("{id}.jsonl"));
    let log = fs::read_to_string(&file).unwrap();
    let (header, entries) = log.split_once('\n').unwrap();
    let mut header: serde_json::Value = serde_json::from_str(header).unwrap();
    for (key, value) in more.as_object().into_iter().flatten() {
        header[key] = value.clone();
    }
    fs::write(file, format!("{header}\n{entries}")).unwrap();
}

/// The checks of a pipeline's work are those of every try of its implementer and of what came
/// after, a manual review's judge included, and no proposing reviewer's.
#[test]
fn the_checks_of_a_pipeline_are_those_of_every_turn_that_wrote() {
    let dir = TempDir::new("pipeline-checks-of");
    let runner = runner(&dir);
    let mut built = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[StageKind::Implement],
    );
    built.pull_text = Some(PullText {
        title: "T".to_owned(),
        body: "B".to_owned(),
    });
    built.implement_run_id = Some("R2".to_owned());
    built.earlier_tries = vec![EarlierTry {
        run_id: "R1".to_owned(),
        stage: 0,
        error: None,
    }];
    let left = |pipeline: &PipelineRun| runner.left_to_the_engineer(pipeline, AutopilotStep::Open);
    let failed = Some("the check `cargo test` failed".to_owned());
    let nothing = serde_json::json!({});
    let review = |reviewer: usize| serde_json::json!({ "review": { "of": "R2", "reviewer": reviewer, "reviewers": 2 } });

    // The first try's check failed, and the second never ran it again.
    write_check(&runner, "R1", &nothing, "cargo test", 1);
    write_check(&runner, "R2", &nothing, "cargo fmt", 0);
    assert_eq!(left(&built), failed);
    write_check(&runner, "R2", &nothing, "cargo test", 0);
    assert_eq!(left(&built), None);

    // A review the engineer asked for: its proposer's calls are not the work's, its judge's are.
    write_check(&runner, "R3", &review(1), "cargo test", 1);
    assert_eq!(left(&built), None);
    write_check(&runner, "R4", &review(2), "cargo test", 1);
    assert_eq!(left(&built), failed);

    // Another thread's run is no part of it.
    write_check(&runner, "R4", &nothing, "cargo test", 1);
    assert_eq!(left(&built), None);

    // One log that cannot be read: what the rest show is not all there is.
    fs::write(runner.repo.runs_dir().join("R1.jsonl"), "no log\n").unwrap();
    assert!(
        left(&built)
            .unwrap()
            .starts_with("its checks could not be read: ")
    );
    built.pull_text = None;
    insert(&runner, built);
    let (_, body) = runner.pipeline_pr_text("R1").unwrap();
    assert!(
        body.contains("### Verification\n- What the checks came to is not known"),
        "{body}"
    );
}

#[test]
fn a_pull_request_takes_the_agent_s_title_and_text_and_else_only_its_last_message() {
    let dir = TempDir::new("pipeline-pr-agent-text");
    let runner = runner(&dir);
    let mut pipe = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[StageKind::Implement],
    );
    pipe.lane = Lane::Easy;
    pipe.number = 14;
    pipe.title = "Cap the fee".to_owned();
    pipe.implement_run_id = Some("R1".to_owned());
    insert(&runner, pipe.clone());

    let block = "<pull-request>\n<title>Cap it</title>\n<body>\nCapped.\n</body>\n</pull-request>";
    let report = "```json\n{\"steps\":[],\"checks\":[]}\n```";
    write_log(
        &runner,
        "R1",
        &[
            "The four cleanup reviewers are running; I'm waiting for all of them.",
            &format!("The fee is capped now.\n\n{block}\n\n{report}"),
        ],
        &[
            serde_json::json!({
                "kind": "pullText", "title": "Cap it", "body": "Capped.", "block": block,
            }),
            serde_json::json!({
                "kind": "report",
                "report": { "steps": [], "checks": [], "cut": 0, "block": report },
            }),
        ],
    );

    let changed = vec![crate::repo::ChangedPath {
        change: crate::repo::Change::Modified,
        path: "src/fee.rs".to_owned(),
    }];

    // No text of the agent's kept with the pipeline: its last message, without its blocks.
    let (title, body) = runner
        .pipeline_pr_text_with_changes("R1", &changed)
        .unwrap();
    assert_eq!(title, "Cap the fee (#14)");
    assert_eq!(
        body,
        "Closes #14\n\nImplemented in Postil (Easy Lane, thread R1).\n\n### Summary\nThe fee is \
         capped now.\n\n### Changes\n- `M` `src/fee.rs`\n"
    );

    // A last message that is its blocks alone says nothing, rather than what came before it.
    write_log(
        &runner,
        "R1",
        &["Waiting on the other three reviewers.", report],
        &[serde_json::json!({
            "kind": "report",
            "report": { "steps": [], "checks": [], "cut": 0, "block": report },
        })],
    );

    let (_, body) = runner
        .pipeline_pr_text_with_changes("R1", &changed)
        .unwrap();
    assert_eq!(
        body,
        "Closes #14\n\nImplemented in Postil (Easy Lane, thread R1).\n\n### Summary\nResolves \
         #14: Cap the fee.\n\n### Changes\n- `M` `src/fee.rs`\n"
    );

    // The agent's own title and text, with an open code block of its closed before what
    // Postil adds.
    pipe.pull_text = Some(PullText {
        title: "Cap the fee at the limit".to_owned(),
        body: "  The fee was never capped.\n\n```\nfee = min(fee, cap)\n".to_owned(),
    });
    insert(&runner, pipe.clone());

    let (title, body) = runner
        .pipeline_pr_text_with_changes("R1", &changed)
        .unwrap();
    assert_eq!(title, "Cap the fee at the limit (#14)");
    assert_eq!(
        body,
        "Closes #14\n\nImplemented in Postil (Easy Lane, thread R1).\n\nThe fee was never \
         capped.\n\n```\nfee = min(fee, cap)\n```\n\n### Changes\n- `M` `src/fee.rs`\n"
    );

    let (_, bare) = runner.pipeline_pr_text_with_changes("R1", &[]).unwrap();
    assert!(bare.ends_with("fee = min(fee, cap)\n```\n"), "{bare}");

    // A text longer than GitHub takes is cut, and says so; a title longer than the button's
    // is cut as its are, beside the issue's number.
    pipe.pull_text = Some(PullText {
        title: "Cap the fee ".repeat(10),
        body: "x".repeat(super::super::pull::BODY_LENGTH),
    });
    insert(&runner, pipe);

    let (long_title, long) = runner.pipeline_pr_text_with_changes("R1", &[]).unwrap();
    assert!(long.ends_with("(The text goes on; the rest is in Postil.)"));
    assert!(long_title.ends_with(" (#14)"), "{long_title}");
    assert!(long_title.chars().count() <= 72, "{long_title}");
    assert!(long.chars().count() < super::super::pull::BODY_LENGTH + 50);
}

/// A pull request whose agent wrote no text of its own is put together from the replies of
/// its implementer and its follow-up: the evidence each gave of its checks and its scope,
/// between its marks, stays in Postil and never reaches GitHub, nor pushes the summary out.
#[test]
fn a_pull_request_leaves_out_the_evidence_of_the_replies_it_is_put_together_from() {
    let dir = TempDir::new("pipeline-pr-evidence");
    let runner = runner(&dir);
    let mut pipe = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[StageKind::Implement],
    );
    pipe.lane = Lane::Easy;
    pipe.number = 14;
    pipe.title = "Cap the fee".to_owned();
    pipe.implement_run_id = Some("R1".to_owned());
    pipe.history_run_ids = vec!["R2".to_owned()];
    insert(&runner, pipe);

    let failing = "error: unused variable `x`\n".repeat(200);
    let implemented = format!(
        "The fee is capped now.\n<evidence>\n`cargo clippy` failed:\n```text\n{failing}```\n\
         Out of scope: the old parser.\n</evidence>"
    );
    write_log(&runner, "R1", &[&implemented], &[]);

    let follow_up = serde_json::json!({
        "kind": "message",
        "text": "Renamed the cap.\n<evidence>\nOut of scope: the docs.\n</evidence>",
    });
    fs::write(
        runner.repo.runs_dir().join("R2.jsonl"),
        format!(
            "{{\"version\":10,\"id\":\"R2\",\"agent\":\"Claude\",\"notes\":[],\
             \"prompt\":\"fix\",\"startedAt\":2,\"followUp\":{{\"of\":\"R1\",\
             \"text\":\"fix\"}}}}\n{follow_up}\n{{\"kind\":\"ended\",\"reason\":\"end_turn\"}}\n"
        ),
    )
    .unwrap();

    let (_, body) = runner.pipeline_pr_text_with_changes("R1", &[]).unwrap();

    assert!(
        body.contains("### Summary\nThe fee is capped now.\n"),
        "{body}"
    );
    assert!(
        body.contains("### Follow-up Updates\nRenamed the cap.\n"),
        "{body}"
    );
    for left_out in [
        "evidence>",
        "unused variable",
        "Out of scope",
        "cargo clippy",
    ] {
        assert!(!body.contains(left_out), "`{left_out}` in:\n{body}");
    }

    // Nor does evidence the agent put inside the text it wrote: it is left out as the run
    // logs that text.
    let marked = "Done.\n<pull-request>\n<title>Cap the fee</title>\n<body>\nCaps it.\n\
         <evidence>\nOut of scope: the docs.\n</evidence>\n</body>\n</pull-request>";
    write_log(&runner, "R3", &[marked], &[]);

    let written = runner.run_by_id("R3").unwrap().state().written_pull_text();

    assert!(
        matches!(&written, Some(Entry::PullText { body, .. }) if body == "Caps it."),
        "{written:?}"
    );
}

/// What a pull request Postil puts together says of a run with no report: nothing of a run
/// that ended without one (issue #229), and the last message of one that was asked for none.
#[test]
fn a_pull_request_takes_no_summary_from_a_run_that_ended_with_no_report() {
    let dir = TempDir::new("pipeline-pr-unreported");
    let runner = runner(&dir);
    let mut pipe = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[StageKind::Implement],
    );
    pipe.lane = Lane::Easy;
    pipe.number = 14;
    pipe.title = "Cap the fee".to_owned();
    pipe.implement_run_id = Some("R1".to_owned());
    insert(&runner, pipe);

    let changed = vec![crate::repo::ChangedPath {
        change: crate::repo::Change::Modified,
        path: "src/fee.rs".to_owned(),
    }];

    // A run logged with neither a report nor its absence (one that was asked for none)
    // gives its last message.
    write_log(&runner, "R1", &["Before.", "The fee is capped now."], &[]);

    let (_, body) = runner
        .pipeline_pr_text_with_changes("R1", &changed)
        .unwrap();
    assert!(
        body.contains("### Summary\nThe fee is capped now.\n"),
        "{body}"
    );

    // A run that ended with no report (issue #229) gives no summary: its last words may say
    // only that its work goes on.
    write_log(
        &runner,
        "R1",
        &["Only the simplification review is still running."],
        &[serde_json::json!({
            "kind": "noReport", "problem": "the reply has no ```json block",
        })],
    );

    let (_, body) = runner
        .pipeline_pr_text_with_changes("R1", &changed)
        .unwrap();
    assert_eq!(
        body,
        "Closes #14\n\nImplemented in Postil (Easy Lane, thread R1).\n\n### Summary\nResolves \
         #14: Cap the fee.\n\n### Changes\n- `M` `src/fee.rs`\n"
    );
}

#[test]
fn the_pull_request_an_agent_wrote_is_the_one_in_the_last_message_that_holds_one() {
    let dir = TempDir::new("pipeline-pr-written");
    let runner = runner(&dir);
    let written = |title: &str| {
        format!("<pull-request>\n<title>{title}</title>\n<body>\nText.\n</body>\n</pull-request>")
    };

    let read = |id: &str, messages: &[&str]| {
        write_log(&runner, id, messages, &[]);

        let run = runner.run_by_id(id).unwrap();
        let state = run.state();
        // Nothing is logged of it in these logs: only what the reply holds is read.
        assert_eq!(state.pull_text(), None);

        state.written_pull_text()
    };
    assert_eq!(read("R1", &["Working.", "Done."]), None);

    let (draft, last) = (written("A draft"), written("The last"));
    let ended_on = format!("Done.\n\n{last}\n\nAnd the report.");
    assert_eq!(
        read("R2", &[&draft, "Changed my mind.", &ended_on, "Bye."]),
        Some(Entry::PullText {
            title: "The last".to_owned(),
            body: "Text.".to_owned(),
            block: last.clone(),
        })
    );

    // One logged is what the run says of it from then on.
    write_log(
        &runner,
        "R3",
        &["Done."],
        &[
            serde_json::json!({"kind": "pullText", "title": "Old", "body": "o", "block": "x"}),
            serde_json::json!({"kind": "pullText", "title": "New", "body": "n", "block": "y"}),
        ],
    );
    assert_eq!(
        runner.run_by_id("R3").unwrap().state().pull_text(),
        Some(("New".to_owned(), "n".to_owned()))
    );
}

/// A follow-up turn on a pipeline that is no longer running is kept with it on disk: a writable
/// one in its history, with the pull request's text it wrote when it wrote one; a read-only one
/// changes nothing.
#[test]
fn a_follow_up_on_a_finished_pipeline_is_saved_with_the_text_it_wrote() {
    let dir = TempDir::new("pipeline-follow-up-saved");
    let runner = runner(&dir);
    let file = runner.repo.pipelines_file();
    let mut pipe = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[StageKind::Implement],
    );
    pipe.stages[0].run_id = Some("R1".to_owned());
    insert(&runner, pipe);

    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    let follow_up = |id: &str, read_only: bool, entries: &str| {
        let header = serde_json::json!({
            "version": 10, "id": id, "agent": "Claude", "notes": [], "prompt": "more",
            "startedAt": 2, "readOnly": read_only, "followUp": {"of": "R1", "text": "more"},
        });
        let log = format!(
            "{header}\n{{\"kind\":\"message\",\"text\":\"Done.\"}}\n{entries}\
             {{\"kind\":\"ended\",\"reason\":\"end_turn\"}}\n"
        );
        fs::write(runs_dir.join(format!("{id}.jsonl")), log).unwrap();
        runner.advance_pipeline("R1", &runner.run_by_id(id).unwrap(), true);

        load_pipelines(&file).remove("R1")
    };

    // A writable follow-up that wrote no text: its run alone is new, and is saved.
    let saved = follow_up("R11", false, "").expect("the follow-up is saved");
    assert_eq!(saved.history_run_ids, ["R11"]);
    assert_eq!(saved.pull_text, None);

    // One that wrote the pull request's text: both are saved.
    let text =
        "{\"kind\":\"pullText\",\"title\":\"Cap it\",\"body\":\"Capped.\",\"block\":\"x\"}\n";
    let saved = follow_up("R12", false, text).unwrap();
    assert_eq!(saved.history_run_ids, ["R11", "R12"]);
    assert_eq!(
        saved.pull_text,
        Some(PullText {
            title: "Cap it".to_owned(),
            body: "Capped.".to_owned(),
        })
    );

    // The same turn read again with another text, its run in the history already: the text
    // alone is new, and is saved.
    let text =
        "{\"kind\":\"pullText\",\"title\":\"Cap it now\",\"body\":\"Capped.\",\"block\":\"x\"}\n";
    let saved = follow_up("R12", false, text).unwrap();
    assert_eq!(saved.history_run_ids, ["R11", "R12"]);
    assert_eq!(saved.pull_text.unwrap().title, "Cap it now");

    // A read-only follow-up is not the pipeline's work.
    let saved = follow_up("R13", true, "").unwrap();
    assert_eq!(saved.history_run_ids, ["R11", "R12"]);
}

/// A pipeline of Autopilot's that stopped for a decision and that the engineer's answer
/// completed takes no step of Autopilot's: it is left for them, and Autopilot is told so.
#[test]
fn a_pipeline_the_engineer_s_answer_completed_is_left_to_them() {
    let dir = TempDir::new("pipeline-decided-left");
    let runner = runner(&dir);
    let told = Arc::new(std::sync::Mutex::new(Vec::new()));
    let tell = Arc::clone(&told);
    runner.set_autopilot_ended_callback(Arc::new(move |_, pipeline| {
        lock(&tell).push(pipeline.autopilot_end.clone());
    }));
    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();

    // Pipeline `id`, stopped for a decision, answered in follow-up `answer` that replies
    // `reply`; the pipeline after it.
    let answered = |id: &str, answer: &str, autopilot: bool, reply: &str| {
        let mut pipe = sample(
            id,
            WorkKind::Issue,
            PipelineStatus::NeedsDecision,
            &[StageKind::Implement],
        );
        pipe.stages[0].run_id = Some(id.to_owned());
        pipe.implement_run_id = Some(id.to_owned());
        pipe.autopilot = autopilot.then_some(AutopilotRule::ImplementEasyIssue);
        insert(&runner, pipe);

        let header = serde_json::json!({
            "version": 10, "id": answer, "agent": "Claude", "notes": [], "prompt": "do it",
            "startedAt": 2, "followUp": {"of": id, "text": "do it"},
        });

        let message = serde_json::json!({"kind": "message", "text": reply});
        fs::write(
            runs_dir.join(format!("{answer}.jsonl")),
            format!("{header}\n{message}\n{{\"kind\":\"ended\",\"reason\":\"end_turn\"}}\n"),
        )
        .unwrap();
        runner.advance_pipeline(id, &runner.run_by_id(answer).unwrap(), true);

        runner.pipeline(id).unwrap()
    };

    let done = answered("R1", "R2", true, "Done.");
    let left = Some(AutopilotEnd::Left {
        why: "it stopped for your decision".to_owned(),
    });

    assert_eq!(done.status, PipelineStatus::Completed);
    assert_eq!(done.autopilot_end, left);
    assert_eq!(
        load_pipelines(&runner.repo.pipelines_file())["R1"].autopilot_end,
        left
    );
    assert_eq!(*lock(&told), [left]);

    // An engineer's own pipeline has no step of Autopilot's to leave.
    let own = answered("R3", "R4", false, "Done.");
    assert_eq!(own.status, PipelineStatus::Completed);
    assert_eq!(own.autopilot_end, None);

    // One that stops for a decision again is left as well, and told of once it completes.
    let again = answered(
        "R5",
        "R6",
        true,
        "Still unsure.\n```json\n{\"needsDecision\":true,\"reason\":\"Which code\",\
         \"questions\":[\"400 or 422?\"],\"options\":[\"400\",\"422\"]}\n```",
    );
    assert_eq!(again.status, PipelineStatus::NeedsDecision);
    assert_eq!(again.autopilot_end, done.autopilot_end);
    assert_eq!(lock(&told).len(), 1);
}

/// The step is the engineer's from the question on: also when the answer left nothing, and a Retry
/// then runs an implementer that asks nothing.
#[test]
fn a_decision_leaves_autopilot_s_step_to_the_engineer_whatever_follows() {
    let left = Some(AutopilotEnd::Left {
        why: "it stopped for your decision".to_owned(),
    });
    let mut pipe = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Running,
        &[StageKind::Implement],
    );
    pipe.autopilot = Some(AutopilotRule::ImplementEasyIssue);
    apply_stage_outcome(&mut pipe, 0, StageOutcome::NeedsDecision);
    assert_eq!(pipe.autopilot_end, left);

    // One that waits in a file of a Postil that did not mark it.
    pipe.autopilot_end = None;
    let nothing = Some("the implementer left no commit".to_owned());
    apply_decision_follow_up(&mut pipe, "R2", "Understood.", nothing);
    assert_eq!(pipe.status, PipelineStatus::Failed);
    assert_eq!(pipe.autopilot_end, left);
}

/// While the turn that may answer a decision is taken in, its thread takes no Apply, Open PR or
/// follow-up: its reviews may be about to run there.
#[test]
fn a_thread_whose_answer_is_taken_in_is_busy() {
    let dir = TempDir::new("pipeline-decided-busy");
    let runner = runner(&dir);
    let asked = |id: &str, status| sample(id, WorkKind::Issue, status, &[StageKind::Implement]);
    insert(&runner, asked("R1", PipelineStatus::NeedsDecision));
    insert(&runner, asked("R5", PipelineStatus::Completed));

    let taking = runner.taking_answer("R1");
    assert!(taking.is_some());
    assert!(runner.thread_busy("R1") && runner.busy());
    assert!(
        !runner.seal_if_idle(),
        "the project stays open for its reviews"
    );
    drop(taking);
    assert!(!runner.thread_busy("R1") && !runner.busy());

    assert!(runner.taking_answer("R5").is_none(), "it asked nothing");
}

/// A window that still shows a question answered in another, closed since, takes in what that one
/// did rather than write over it.
#[test]
fn a_decision_answered_in_another_window_is_not_answered_again() {
    let dir = TempDir::new("pipeline-decided-before");
    let runner = runner(&dir);
    let stages = [StageKind::Implement, StageKind::ReviewPropose];
    let mut asked = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::NeedsDecision,
        &stages,
    );
    asked.owner_pid = None;
    insert(&runner, asked);

    let mut done = sample("R1", WorkKind::Issue, PipelineStatus::Completed, &stages);
    done.owner_pid = None;
    write_file(&runner.repo.pipelines_file(), &[done]);

    let refused = runner.pipeline_followed_up("R1").unwrap_err();
    assert!(refused.to_string().contains("another window"), "{refused}");
    let now = runner.pipeline("R1").unwrap().status;
    assert_eq!(now, PipelineStatus::Completed);
    assert!(runner.refuse_going_on("R1").is_ok());
    assert!(runner.taking_answer("R1").is_none());
}

/// A pipeline another window went on with since this one read it is followed up from its
/// implementation, not from the plan this window still shows as its last run.
#[test]
fn the_latest_turn_is_of_the_pipeline_as_another_window_left_it() {
    let dir = TempDir::new("pipeline-latest-turn-elsewhere");
    let runner = runner(&dir);
    std::fs::create_dir_all(runner.repo.runs_dir()).unwrap();
    let stages = [StageKind::Plan, StageKind::Implement];
    let mut planning = sample("R1", WorkKind::Issue, PipelineStatus::Running, &stages);
    planning.owner_pid = None;
    planning.implement_run_id = None;
    insert(&runner, planning);

    let mut done = sample("R1", WorkKind::Issue, PipelineStatus::Completed, &stages);
    done.owner_pid = None;
    done.implement_run_id = Some("R2".to_owned());
    write_file(&runner.repo.pipelines_file(), &[done]);

    assert_eq!(runner.latest_turn("R1").unwrap(), "R2");
    let mine = runner.pipeline("R1").unwrap();
    assert_eq!(mine.status, PipelineStatus::Running, "only read");
}

/// An answer to a judge that stopped to ask, whose stage failed, goes to another run with the
/// question: nothing else tells the agent there of it.
#[test]
fn an_answer_to_a_failed_judge_carries_its_question() {
    let dir = TempDir::new("pipeline-answer-failed-judge");
    let runner = runner(&dir);
    let stages = [StageKind::Implement, StageKind::ReviewJudge];
    let mut asked = sample("R1", WorkKind::Issue, PipelineStatus::Failed, &stages);
    asked.stages[1].run_id = Some("R2".to_owned());
    asked.stages[1].status = StageStatus::Failed;
    asked.stages[1].read_only = false;
    write_log(&runner, "R2", &["Option A or option B?"], &[]);

    let words = runner.words_about("Option B.", ("R2", "R1"), Some(&asked));
    let label = &asked.stages[1].label;
    assert!(
        words.starts_with(&format!(
            "Option B.\n\nThe engineer wrote this as they read what {label} ("
        )),
        "{words}"
    );
    assert!(words.contains("Option A or option B?"), "{words}");
}

/// A gate that waited when the project was last closed is told of as closed once it is settled.
#[test]
fn a_gate_read_from_the_file_is_told_of_as_closed_once_settled() {
    let dir = TempDir::new("pipeline-gate-reopened");
    let file = runner(&dir).repo.pipelines_file();
    let mut gated = sample("R1", WorkKind::Issue, PipelineStatus::AwaitingGate, &HARD);
    gated.owner_pid = None;
    write_file(&file, &[gated]);

    let reopened = runner(&dir);
    let told = Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = Arc::clone(&told);
    reopened.set_request_callback(Arc::new(move |_, request| {
        lock(&kept).push(request.state);
    }));
    reopened.pipeline_changed();
    assert!(lock(&told).is_empty(), "it waits still");

    reopened.stop_pipeline("R1");
    assert_eq!(*lock(&told), [RequestState::Closed]);
}

/// Another Postil that is running holds the pipeline: it alone may run its reviews.
#[test]
fn a_decision_another_window_holds_is_not_answered_here() {
    let dir = TempDir::new("pipeline-decided-elsewhere");
    let runner = runner(&dir);
    let file = runner.repo.pipelines_file();
    let other = std::process::id() + 1;
    let path = owner_lock_file(&file, other);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let held = fs::File::create(&path).unwrap();
    held.try_lock().unwrap();

    let mut asked = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::NeedsDecision,
        &[StageKind::Implement, StageKind::ReviewPropose],
    );
    asked.owner_pid = Some(other);
    insert(&runner, asked);

    let refused = runner.refuse_going_on("R1").unwrap_err();
    assert!(matches!(refused, Error::PipelineConflict(_)), "{refused}");
}

/// One that waits for an answer is not active, so another may be started for its issue: the answer
/// is kept, and the reviews wait for a Retry, as two pipelines never run for one issue.
#[test]
fn an_answered_pipeline_whose_issue_another_took_waits_for_a_retry() {
    let dir = TempDir::new("pipeline-decided-taken");
    let runner = runner(&dir);
    let stages = [StageKind::Implement, StageKind::ReviewPropose];
    let mut asked = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::NeedsDecision,
        &stages,
    );
    asked.implement_run_id = Some("R1".to_owned());
    asked.stages[0].run_id = Some("R1".to_owned());
    asked.stages[0].status = StageStatus::Completed;
    insert(&runner, asked);
    insert(
        &runner,
        sample("R3", WorkKind::Issue, PipelineStatus::Running, &stages),
    );

    let runs_dir = runner.repo.runs_dir();
    fs::create_dir_all(&runs_dir).unwrap();
    fs::write(
        runs_dir.join("R2.jsonl"),
        "{\"version\":10,\"id\":\"R2\",\"agent\":\"Claude\",\"notes\":[],\"prompt\":\"422\",\
         \"startedAt\":2,\"followUp\":{\"of\":\"R1\",\"text\":\"422\"}}\n\
         {\"kind\":\"message\",\"text\":\"Returned 422.\"}\n\
         {\"kind\":\"ended\",\"reason\":\"end_turn\"}\n",
    )
    .unwrap();
    runner.advance_pipeline("R1", &runner.run_by_id("R2").unwrap(), true);

    let kept = runner.pipeline("R1").unwrap();
    assert_eq!(kept.status, PipelineStatus::Failed);
    assert_eq!(kept.stages[0].status, StageStatus::Completed);
    assert_eq!(kept.stages[1].status, StageStatus::Failed);
    let why = kept.stages[1].error.as_deref().unwrap();
    assert!(why.contains("Pipeline R3 is already"), "{why}");
}

/// A step Postil closed on is said so wherever the file is read, and a Postil that loads it
/// tells Autopilot's history as soon as the history is wired.
#[test]
fn a_step_postil_closed_on_is_marked_on_every_read_and_told_once_loaded() {
    let dir = TempDir::new("pipeline-step-interrupted-told");
    let first = runner(&dir);
    let file = first.repo.pipelines_file();
    drop(first);

    let mut cut = sample("R3", WorkKind::Issue, PipelineStatus::Completed, &[]);
    cut.autopilot = Some(AutopilotRule::ImplementEasyIssue);
    cut.autopilot_end = Some(AutopilotEnd::UnderWay);
    cut.owner_pid = None;

    // A step that ended is not told again.
    let mut ended = cut.clone();
    ended.id = "R5".to_owned();
    ended.autopilot_end = Some(AutopilotEnd::Done);
    write_file(&file, &[cut, ended]);

    let failed = |end: &Option<AutopilotEnd>| matches!(end, Some(AutopilotEnd::Failed { why }) if why.starts_with("Postil closed"));
    assert!(failed(&read_pipelines_summary(&file)[0].autopilot_end));

    let runner = runner(&dir);
    assert!(failed(&runner.pipeline("R3").unwrap().autopilot_end));

    let told = Arc::new(std::sync::Mutex::new(Vec::new()));
    let tell = Arc::clone(&told);
    runner.set_autopilot_ended_callback(Arc::new(move |_, pipeline| {
        lock(&tell).push((pipeline.id.clone(), pipeline.autopilot_end.clone()));
    }));

    let told = lock(&told).clone();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].0, "R3");
    assert!(failed(&told[0].1), "{told:?}");
}

/// The engineer opened the pull request of a pipeline Autopilot built before its step was
/// taken: the step is theirs, left, and not failed.
#[test]
fn a_pull_request_the_engineer_opened_first_leaves_autopilot_s_step() {
    let dir = TempDir::new("pipeline-step-taken-first");
    let runner = runner(&dir);
    seed_pr_thread(&runner.repo, dir.path(), "R1", 9, true);

    let mut built = sample("R1", WorkKind::Issue, PipelineStatus::Completed, &[]);
    built.autopilot = Some(AutopilotRule::ImplementEasyIssue);
    built.autopilot_end = Some(AutopilotEnd::UnderWay);
    built.pull_text = Some(PullText {
        title: "Cap it".to_owned(),
        body: "Capped.".to_owned(),
    });
    insert(&runner, built);
    runner.take_autopilot_step("R1");
    assert_eq!(
        runner.pipeline("R1").unwrap().autopilot_end,
        Some(AutopilotEnd::Left {
            why: "its pull request was opened already".to_owned()
        })
    );

    // Or their own opening of it is under way in this window.
    let mut pushing = sample("R2", WorkKind::Issue, PipelineStatus::Completed, &[]);
    pushing.autopilot = Some(AutopilotRule::ImplementEasyIssue);
    pushing.autopilot_end = Some(AutopilotEnd::UnderWay);
    insert(&runner, pushing);
    lock(&runner.pull_work).insert("R2".to_owned(), crate::run::pull::PullWork::Opening);
    runner.take_autopilot_step("R2");
    assert_eq!(
        runner.pipeline("R2").unwrap().autopilot_end,
        Some(AutopilotEnd::Left {
            why: "your own work on its pull request was under way".to_owned()
        })
    );
}

/// A pipeline Autopilot launched that completes once Autopilot was turned off takes no step
/// of Autopilot's: nothing is opened or pushed on GitHub, and it is left to the engineer, who
/// opens its pull request as for their own pipeline (issue #276). On, the step goes on to its
/// other checks.
#[test]
fn a_pipeline_that_completes_once_autopilot_is_off_is_left_to_the_engineer() {
    let dir = TempDir::new("pipeline-step-autopilot-off");
    let runner = runner(&dir);
    let told = Arc::new(std::sync::Mutex::new(Vec::new()));
    let tell = Arc::clone(&told);
    runner.set_autopilot_ended_callback(Arc::new(move |_, pipeline| {
        lock(&tell).push(pipeline.autopilot_end.clone());
    }));

    let on = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reads = Arc::clone(&on);
    runner.set_autopilot_on_check(Arc::new(move || {
        reads.load(std::sync::atomic::Ordering::SeqCst)
    }));

    let built = |id: &str, rule| {
        let mut built = sample(id, WorkKind::Issue, PipelineStatus::Completed, &[]);
        built.autopilot = Some(rule);
        built.writable_pr = true;
        built.autopilot_end = Some(AutopilotEnd::UnderWay);
        built.pull_text = Some(PullText {
            title: "Cap it".to_owned(),
            body: "Capped.".to_owned(),
        });

        built
    };

    let off = Some(AutopilotEnd::Left {
        why: "Autopilot was turned off".to_owned(),
    });

    insert(&runner, built("R1", AutopilotRule::ImplementEasyIssue));
    runner.take_autopilot_step("R1");
    assert_eq!(runner.pipeline("R1").unwrap().autopilot_end, off);
    assert_eq!(
        load_pipelines(&runner.repo.pipelines_file())["R1"].autopilot_end,
        off
    );
    assert_eq!(*lock(&told), [off]);
    assert!(!runner.pull_work_under_way("R1"), "nothing was opened");

    // On again, the step is Autopilot's: here it finds the work the engineer's already.
    on.store(true, std::sync::atomic::Ordering::SeqCst);
    insert(&runner, built("R2", AutopilotRule::ImplementEasyIssue));
    lock(&runner.pull_work).insert("R2".to_owned(), crate::run::pull::PullWork::Opening);
    runner.take_autopilot_step("R2");
    assert_eq!(
        runner.pipeline("R2").unwrap().autopilot_end,
        Some(AutopilotEnd::Left {
            why: "your own work on its pull request was under way".to_owned()
        })
    );
}

/// A judge's verdicts are read from its reply without the pull request it wrote: a line of
/// the pull request's text that reads as a verdict is none.
#[test]
fn a_judge_s_verdicts_are_not_read_from_its_pull_request() {
    let dir = TempDir::new("pipeline-judge-pr-verdicts");
    let runner = runner(&dir);
    let mut judged = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Running,
        &[StageKind::ReviewJudge],
    );
    judged.stages[0].run_id = Some("R1".to_owned());
    judged.findings = vec![Finding {
        id: "F1".to_owned(),
        note: None,
        path: Some("src/a.rs".to_owned()),
        line: Some(4),
        text: "The lock is held too long.".to_owned(),
        fix: None,
        memory: None,
        verdict: None,
        settled: false,
    }];
    insert(&runner, judged);

    let block = "<pull-request>\n<title>Hold it less</title>\n<body>\nF1: rejected - an old \
                 note\n</body>\n</pull-request>";
    write_log(
        &runner,
        "R1",
        &[&format!("F1: accepted - narrowed the lock\n\n{block}")],
        &[serde_json::json!({
            "kind": "pullText", "title": "Hold it less", "body": "F1: rejected - an old note",
            "block": block,
        })],
    );
    runner.advance_pipeline("R1", &runner.run_by_id("R1").unwrap(), true);
    let done = runner.pipeline("R1").unwrap();
    assert_eq!(done.status, PipelineStatus::Completed, "{done:?}");

    let verdict = done.findings[0].verdict.as_ref().unwrap();
    assert_eq!(verdict.word, Ruling::Accepted, "{verdict:?}");
    assert_eq!(done.pull_text.unwrap().title, "Hold it less");
}

/// A pipeline read again from the file that a Postil which closed left under way, running
/// or with Autopilot's step being taken, replaces this window's copy of it, now stopped or
/// failed; a copy this window knows ended is kept.
#[test]
fn a_pipeline_read_again_that_a_closed_postil_left_under_way_replaces_this_copy() {
    let dir = TempDir::new("pipeline-refresh-interrupted");
    let runner = runner(&dir);
    let file = runner.repo.pipelines_file();
    let gone = std::process::id() + 7;
    let mut stepping = sample("R1", WorkKind::Issue, PipelineStatus::Completed, &[]);
    stepping.autopilot = Some(AutopilotRule::ImplementEasyIssue);
    stepping.autopilot_end = Some(AutopilotEnd::UnderWay);
    stepping.owner_pid = Some(gone);

    let mut ran = running("R2", gone);
    ran.autopilot = None;

    let mut done = stepping.clone();
    done.id = "R3".to_owned();
    write_file(&file, &[stepping.clone(), ran.clone(), done.clone()]);

    // This window read each as the file holds it, and has since seen R3's step end.
    let mut map = HashMap::new();
    for mut mine in [stepping, ran, done] {
        mine.seen = Some(fingerprint(&mine));
        if mine.id == "R3" {
            mine.autopilot_end = Some(AutopilotEnd::Done);
        }
        map.insert(mine.id.clone(), mine);
    }

    for id in ["R1", "R2", "R3"] {
        let refreshed = runner.load_pipeline_from_file(id);
        Runner::apply_refreshed_pipeline(&mut map, id, refreshed);
    }

    assert!(
        matches!(&map["R1"].autopilot_end, Some(AutopilotEnd::Failed { why }) if why.starts_with("Postil closed")),
        "{:?}",
        map["R1"].autopilot_end
    );
    assert_eq!(map["R2"].status, PipelineStatus::Stopped);
    assert_eq!(map["R3"].autopilot_end, Some(AutopilotEnd::Done));
}

/// Only a pipeline at work in another process is said to run elsewhere.
#[test]
fn a_pipeline_runs_elsewhere_while_another_process_has_it_at_work() {
    let other = running("R1", std::process::id() + 7);
    assert!(other.runs_elsewhere());
    assert!(!running("R1", std::process::id()).runs_elsewhere());

    let mut done = other;
    done.status = PipelineStatus::Completed;
    assert!(!done.runs_elsewhere());
}

/// The page's list follows what another window does to a pipeline: each stage it moves on to,
/// and that it stopped when that window closed without writing so.
#[test]
fn the_page_s_list_follows_a_pipeline_of_another_window_to_its_end() {
    let dir = TempDir::new("pipeline-follow");
    let runner = runner(&dir);
    let file = runner.repo.pipelines_file();
    let gone = std::process::id() + 7;
    let mut ran = running("R1", gone);
    write_file(&file, std::slice::from_ref(&ran));

    // As this window read it while the other one lived.
    ran.seen = Some(fingerprint(&ran));
    insert(&runner, ran.clone());
    *lock(&runner.pipelines_followed) = crate::repo::FileStamp::at(&file);
    runner.follow_pipelines();
    assert_eq!(
        runner.pipeline("R1").unwrap().status,
        PipelineStatus::Stopped
    );
    assert_eq!(runner.running_pipeline_count(), 0);

    // Gone on with in a third window, and finished there.
    let mut done = ran;
    done.status = PipelineStatus::Completed;
    done.title = "Finished in another window".to_owned();
    write_file(&file, &[done]);
    runner.follow_pipelines();
    assert_eq!(
        runner.pipeline("R1").unwrap().status,
        PipelineStatus::Completed
    );
}

/// The pipelines another window saved are merged in with a step a closed Postil left under
/// way said failed.
#[test]
fn pipelines_merged_from_the_file_say_a_step_postil_closed_on_failed() {
    let dir = TempDir::new("pipeline-merge-interrupted");
    let file = dir.path().join("postil/pipelines.json");
    let mut stepping = sample("R1", WorkKind::Issue, PipelineStatus::Completed, &[]);
    stepping.autopilot = Some(AutopilotRule::ImplementEasyIssue);
    stepping.autopilot_end = Some(AutopilotEnd::UnderWay);
    stepping.owner_pid = Some(std::process::id() + 7);
    write_file(&file, &[stepping]);

    let mut map = HashMap::new();
    Runner::refresh_pipelines_from_disk(&file, &mut map);
    assert!(
        store::step_interrupted(&map["R1"]),
        "{:?}",
        map["R1"].autopilot_end
    );
}

/// A follow-up of a pipeline's stage goes on in that stage's reopened session only when no
/// stage ran after it, and never when the stage was told to change nothing.
#[test]
fn a_follow_up_reopens_a_stage_s_session_only_when_no_stage_ran_after_it() {
    use crate::run::resume::may_reopen;

    let stages = [StageKind::Implement, StageKind::ReviewPropose];
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Completed, &stages);
    pipeline.stages[0].run_id = Some("R1".to_owned());
    assert!(
        may_reopen(false, Some(&pipeline), "R1"),
        "the last stage that ran"
    );
    assert!(
        !may_reopen(true, Some(&pipeline), "R1"),
        "told to change nothing"
    );
    pipeline.stages[1].run_id = Some("R2".to_owned());
    assert!(
        !may_reopen(false, Some(&pipeline), "R1"),
        "a reviewer ran after it"
    );
    assert!(
        may_reopen(false, Some(&pipeline), "R2"),
        "the reviewer itself ran last"
    );
    assert!(
        may_reopen(false, Some(&pipeline), "R3"),
        "a follow-up of the pipeline"
    );
    assert!(may_reopen(false, None, "R1"), "no pipeline");
    assert!(!may_reopen(true, None, "R1"));
}

#[test]
fn a_pipeline_s_thread_keeps_the_session_of_its_implementer_and_its_follow_ups_only() {
    use crate::run::resume::authors_in;

    let stages = [StageKind::Implement, StageKind::ReviewPropose];
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Completed, &stages);
    pipeline.stages[0].run_id = Some("R1".to_owned());
    pipeline.stages[1].run_id = Some("R2".to_owned());
    assert!(authors_in(None, "R1"), "a thread without a pipeline");
    assert!(authors_in(Some(&pipeline), "R1"), "the implementer");
    assert!(!authors_in(Some(&pipeline), "R2"), "a reviewer");
    assert!(
        authors_in(Some(&pipeline), "R3"),
        "a follow-up of the pipeline"
    );
}

#[test]
fn the_authors_of_a_pull_request_are_the_writing_stages_of_the_thread_that_opened_it() {
    let dir = TempDir::new("pipeline-pr-author");
    let runner = runner(&dir);
    let url = "https://github.com/o/r/pull/9";
    let names = |authors: Vec<AgentChoice>| -> Vec<(String, Option<String>)> {
        authors.into_iter().map(|a| (a.name, a.model)).collect()
    };
    assert_eq!(names(runner.pr_authors(9, url)), [], "no thread opened it");
    seed_pr_thread(&runner.repo, dir.path(), "R1", 9, true);

    let mut built = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[
            StageKind::Plan,
            StageKind::Implement,
            StageKind::ReviewPropose,
            StageKind::ReviewJudge,
        ],
    );
    built.stages[0].agent = "Claude".to_owned();
    built.stages[1].agent = "Codex".to_owned();
    built.stages[1].model = Some("o3-pro".to_owned());
    built.stages[2].agent = "Grok".to_owned();

    // The judge of an issue's lane applies the findings: it writes too.
    built.stages[3].agent = "Gemini".to_owned();
    built.stages[3].read_only = false;
    insert(&runner, built);
    assert_eq!(
        names(runner.pr_authors(9, url)),
        [
            ("Codex".to_owned(), Some("o3-pro".to_owned())),
            ("Gemini".to_owned(), None)
        ]
    );
    assert!(!runner.pr_authors(9, "").is_empty(), "any address of #9");
    assert_eq!(
        names(runner.pr_authors(9, "https://github.com/fork/r/pull/9")),
        []
    );
    assert_eq!(names(runner.pr_authors(8, url)), []);

    // A thread no pipeline names: the agents of its runs that could write, the first run and
    // the follow-ups chained to it; a planner's only read, and a run of another thread is not
    // one of them.
    lock(&runner.pipelines).remove("R1");
    assert_eq!(names(runner.pr_authors(9, url)), [], "no run log to read");
    fs::create_dir_all(runner.repo.runs_dir()).unwrap();

    let log = |id: &str, agent: &str, extra: &str| {
        fs::write(
            runner.repo.runs_dir().join(format!("{id}.jsonl")),
            format!(
                "{{\"version\":10,\"id\":\"{id}\",\"agent\":\"{agent}\",\"notes\":[],\
                 \"prompt\":\"p\",\"startedAt\":1{extra}}}\n"
            ),
        )
        .unwrap();
    };
    log("R1", "Claude", ",\"readOnly\":true");
    log("R2", "Grok", "");
    log(
        "R3",
        "Codex",
        ",\"followUp\":{\"of\":\"R1\",\"text\":\"go\"}",
    );
    log(
        "R4",
        "Aider",
        ",\"followUp\":{\"of\":\"R2\",\"text\":\"go\"}",
    );
    log(
        "R5",
        "Gemini",
        ",\"followUp\":{\"of\":\"R3\",\"text\":\"go\"}",
    );
    assert_eq!(
        names(runner.pr_authors(9, url)),
        [("Codex".to_owned(), None), ("Gemini".to_owned(), None)]
    );
    log("R1", "Claude", "");
    assert_eq!(
        names(runner.pr_authors(9, url))[0],
        ("Claude".to_owned(), None),
        "a first run that could write wrote"
    );

    // A thread that pushes to a pull request opened elsewhere did not write it.
    crate::thread::update(&runner.repo, "R1", |thread| {
        thread.pull_request.as_mut().unwrap().target_ref = Some("feat/x".to_owned());
    })
    .unwrap();
    assert_eq!(names(runner.pr_authors(9, url)), []);
    assert!(crate::thread::that_opened(&runner.repo, 9, url).is_none());
}

#[test]
fn a_review_at_a_commit_counts_while_it_runs_or_once_it_completed_cleared_or_not() {
    let dir = TempDir::new("pipeline-reviewed-at-head");
    let runner = runner(&dir);
    assert!(!runner.reviewed_at_head(7, "abc"));

    let review = |id: &str, status, head: &str, writable: bool| {
        let mut p = sample(
            id,
            WorkKind::PullRequest,
            status,
            &[StageKind::ReviewPropose],
        );
        p.head_oid = Some(head.to_owned());
        p.writable_pr = writable;
        p.pr_review_submitted = Some(PrSubmitted {
            requested: None,
            verdict: PrReviewVerdict::Comment,
            comments_count: 0,
            submitted_at: 1,
        });
        insert(&runner, p);
    };
    review("R1", PipelineStatus::Failed, "abc", false);
    review("R2", PipelineStatus::Completed, "abc", true);
    review("R3", PipelineStatus::Completed, "old", false);
    assert!(
        !runner.reviewed_at_head(7, "abc"),
        "a failed review reviewed nothing, and a fix is no review"
    );
    review("R4", PipelineStatus::Stopped, "abc", false);
    assert!(!runner.reviewed_at_head(7, "abc"));
    review("R5", PipelineStatus::Running, "abc", false);
    assert!(runner.reviewed_at_head(7, "abc"));
    lock(&runner.pipelines).remove("R5");
    review("R6", PipelineStatus::Completed, "abc", false);
    assert!(runner.reviewed_at_head(7, "abc"));
    assert!(!runner.reviewed_at_head(8, "abc"));
    assert!(runner.reviewed_at_head(7, "old"));

    // Cleared, one by one: a completed review still counts, a failed or stopped one, or a
    // fix, does not.
    for id in ["R1", "R2", "R4", "R6", "R3"] {
        runner.remove_finished_pipeline(id).unwrap().unwrap();
    }

    assert!(runner.reviewed_at_head(7, "abc"));
    assert!(runner.reviewed_at_head(7, "old"));
    assert!(!runner.reviewed_at_head(8, "abc"));
    assert!(!runner.reviewed_at_head(7, "def"));

    let fresh = self::runner(&dir);
    assert!(
        fresh.reviewed_at_head(7, "abc"),
        "another window reads it too"
    );

    // A failed review cleared with Clear Done counts as nothing.
    review("R7", PipelineStatus::Failed, "def", false);
    review("R8", PipelineStatus::Completed, "ghi", true);

    let (cleared, _) = runner.drop_pipelines(&["R7".to_owned(), "R8".to_owned()]);
    assert_eq!(cleared.len(), 2);
    assert!(!runner.reviewed_at_head(7, "def"));
    assert!(!runner.reviewed_at_head(7, "ghi"));
    review("R9", PipelineStatus::Completed, "jkl", false);

    let (cleared, _) = runner.drop_pipelines(&["R9".to_owned()]);
    assert_eq!(cleared.len(), 1);
    assert!(runner.reviewed_at_head(7, "jkl"));
}

/// With no text of the agent's and no plan, the summary Postil writes says which issue the
/// work resolves, and that `#N` stays; the issue's title, cut to fit, closes no other issue.
#[test]
fn a_pull_request_postil_writes_resolves_its_issue_and_closes_no_other() {
    let dir = TempDir::new("pipeline-pr-resolves");
    let runner = runner(&dir);
    let j = crate::github::closing::JOINER;
    let mut pipe = sample(
        "R1",
        WorkKind::Issue,
        PipelineStatus::Completed,
        &[StageKind::Implement],
    );
    pipe.number = 42;
    pipe.title = "Cap the fee, which fixes #1".to_owned();
    pipe.plan = None;
    insert(&runner, pipe);

    let (title, body) = runner.pipeline_pr_text("R1").unwrap();
    assert_eq!(title, format!("Cap the fee, which f{j}ixes #1 (#42)"));
    assert!(body.starts_with("Closes #42\n"), "{body}");
    assert!(
        body.contains(&format!(
            "### Summary\nResolves #42: Cap the fee, which f{j}ixes #1.\n"
        )),
        "{body}"
    );

    // A title cut to fit is defused once cut: the keyword it keeps is broken, and the
    // joiner is the one character past Postil's length.
    let mut long = sample("R2", WorkKind::Issue, PipelineStatus::Completed, &[]);
    long.number = 42;
    long.title = format!("{}fixes #3 and much more said after it", "Split ".repeat(8));
    long.plan = None;
    insert(&runner, long);

    let (title, _) = runner.pipeline_pr_text("R2").unwrap();
    assert_eq!(
        title,
        format!("{}f{j}ixes #3 and much… (#42)", "Split ".repeat(8))
    );
    assert!(title.replace(j, "").chars().count() <= super::super::pull::TITLE_LENGTH);
}

#[test]
fn a_check_postil_closed_on_was_stopped() {
    let dir = TempDir::new("pipeline-own-check");
    let file = dir.path().join("pipelines.json");
    let mut pipeline = sample("R1", WorkKind::Issue, PipelineStatus::Completed, &HARD);
    pipeline.owner_pid = None;
    pipeline.own_check = Some(OwnCheck {
        command: "npm test".to_owned(),
        commit: "abc".to_owned(),
        state: CheckState::UnderWay,
    });

    assert!(store::mark_interrupted(&file, &mut pipeline));
    let state = |pipeline: &PipelineRun| pipeline.own_check.clone().map(|check| check.state);
    assert_eq!(state(&pipeline), Some(CheckState::Stopped));
    assert!(!store::mark_interrupted(&file, &mut pipeline));
}
