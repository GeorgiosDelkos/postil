use super::ci_log::{CI_FETCH_WAITERS, CiTarget};
use super::notify::{notification_for, request_notification};
use super::*;
use crate::github::{GhIssue, GhPr};
use crate::hub::{HubManager, evaluate_issue, evaluate_pr};
use crate::settings::NotificationLevel;

fn sample_event(item: &HubItem, event_kind: HubEventKind) -> HubEvent {
    HubEvent {
        id: "ev-1".to_owned(),
        timestamp: 100,
        repo_path: item.repo_path.clone(),
        repo_name: item.repo_name.clone(),
        kind: item.kind,
        number: item.number,
        title: item.title.clone(),
        url: item.url.clone(),
        revision: item.revision.clone(),
        priority: item.priority,
        event_kind,
        summary: event_kind.summary().to_owned(),
        read: false,
    }
}

fn sample_pr(author: &str, labels: &[&str], is_draft: bool) -> HubItem {
    evaluate_pr(
        "/tmp/repo",
        "postil",
        GhPr {
            number: 42,
            title: "Fix worker".to_owned(),
            body: String::new(),
            url: "https://github.com/org/repo/pull/42".to_owned(),
            labels: labels.iter().map(|s| (*s).to_owned()).collect(),
            assignees: Vec::new(),
            author: author.to_owned(),
            head_ref: "fix/worker".to_owned(),
            head_oid: "sha1".to_owned(),
            base_ref: "main".to_owned(),
            is_draft,
            is_cross_repository: false,
            mergeable: "MERGEABLE".to_owned(),
            merge_state: String::new(),
            auto_merge: false,
            review_decision: String::new(),
            checks_state: "failing".to_owned(),
            checks: Vec::new(),
            additions: 50,
            deletions: 10,
            changed_files: 3,
            created_at: "t1".to_owned(),
            updated_at: "t1".to_owned(),
        },
        Vec::new(),
        &[],
    )
}

fn sample_issue(title: &str, labels: &[&str]) -> HubItem {
    evaluate_issue(
        "/tmp/repo",
        "postil",
        GhIssue {
            number: 7,
            title: title.to_owned(),
            body: String::new(),
            url: "https://github.com/org/repo/issues/7".to_owned(),
            labels: labels.iter().map(|s| (*s).to_owned()).collect(),
            assignees: Vec::new(),
            author: "alice".to_owned(),
            created_at: "t1".to_owned(),
            updated_at: "t1".to_owned(),
        },
        Vec::new(),
        &[],
    )
}

#[test]
fn a_daily_limit_holds_until_the_launch_that_took_its_last_place_is_a_day_old() {
    const NOW: u64 = 1_000_000;
    const DAY: u64 = 24 * 60 * 60;
    let hold = |launches: &[u64], limit| daily_hold(launches.iter().copied(), limit, NOW);
    let until = |until| Some(DailyHold { limit: 2, until });

    assert_eq!(hold(&[], 1), None);
    assert_eq!(hold(&[NOW - 5], 2), None);
    assert_eq!(hold(&[NOW - 50, NOW - 5], 2), until(NOW - 50 + DAY));
    // A limit lowered under what was launched waits for the launch that leaves room.
    assert_eq!(
        hold(&[NOW - 90, NOW - 5, NOW - 50], 2),
        until(NOW - 50 + DAY)
    );
    // A launch a day old counts no more.
    assert_eq!(hold(&[NOW - DAY, NOW - 5], 2), None);
    assert_eq!(hold(&[NOW - DAY + 1, NOW - 5], 2), until(NOW + 1));
    // Nor does one dated after now.
    assert_eq!(hold(&[NOW + DAY, NOW - 5], 2), None);
}

#[test]
fn auto_review_pr_skips_drafts_and_ignored_labels() {
    let settings = AutopilotSettings {
        enabled: true,
        auto_review_prs: true,
        ..Default::default()
    };

    let draft = sample_pr("bob", &[], true);
    assert!(
        evaluate_event(
            &sample_event(&draft, HubEventKind::PrOpened),
            &draft,
            &settings,
            None,
            false
        )
        .is_none()
    );

    // A draft Postil opened is reviewed before it is marked ready, when opened and pushed to.
    for event in [HubEventKind::PrOpened, HubEventKind::PrUpdated] {
        assert!(matches!(
            evaluate_event(&sample_event(&draft, event), &draft, &settings, None, true),
            Some(RuleMatch::Launch(AutopilotPlan {
                rule: AutopilotRule::ReviewPr,
                writable_pr: false,
                ..
            }))
        ));
    }

    let off = AutopilotSettings {
        auto_review_prs: false,
        ..settings.clone()
    };
    assert!(
        evaluate_event(
            &sample_event(&draft, HubEventKind::PrOpened),
            &draft,
            &off,
            None,
            true
        )
        .is_none()
    );

    let wip = sample_pr("bob", &["WIP"], false);
    assert!(matches!(
        evaluate_event(
            &sample_event(&wip, HubEventKind::PrOpened),
            &wip,
            &settings,
            None,
            false
        ),
        Some(RuleMatch::Skip {
            outcome: AutopilotOutcome::SkippedIgnoredLabel,
            ..
        })
    ));

    let ready = sample_pr("bob", &[], false);
    assert!(matches!(
        evaluate_event(
            &sample_event(&ready, HubEventKind::PrReadyForReview),
            &ready,
            &settings,
            None,
            false
        ),
        Some(RuleMatch::Launch(AutopilotPlan {
            rule: AutopilotRule::ReviewPr,
            writable_pr: false,
            ..
        }))
    ));
}

#[test]
fn review_reasons_read_as_sentences() {
    let settings = AutopilotSettings {
        enabled: true,
        auto_review_prs: true,
        ..Default::default()
    };

    let ready = sample_pr("bob", &[], false);
    let reason = |event: &HubEvent| match evaluate_event(event, &ready, &settings, None, false) {
        Some(RuleMatch::Launch(plan)) => plan.reason,
        other => panic!("expected a review, got {other:?}"),
    };
    for (kind, said) in [
        (HubEventKind::PrOpened, "PR #42 opened"),
        (
            HubEventKind::PrReadyForReview,
            "PR #42 marked ready for review",
        ),
        (HubEventKind::PrUpdated, "New commits pushed to PR #42"),
    ] {
        assert_eq!(reason(&sample_event(&ready, kind)), said);
    }

    // A catch-up's event, in words of its own: no "turned on on PR #42".
    let standing = hub::standing_event(
        &ready,
        HubEventKind::PrOpened,
        "Open when Autopilot was turned on",
    );
    assert_eq!(
        reason(&standing),
        "PR #42: Open when Autopilot was turned on"
    );
}

#[test]
fn auto_fix_ci_only_triggers_for_current_user() {
    let settings = AutopilotSettings {
        enabled: true,
        auto_fix_my_failing_ci: true,
        ..Default::default()
    };

    let pr = sample_pr("sam", &[], false);
    let ev = sample_event(&pr, HubEventKind::PrCiFailed);

    assert!(matches!(
        evaluate_event(&ev, &pr, &settings, Some("other"), false),
        Some(RuleMatch::Skip {
            outcome: AutopilotOutcome::SkippedNotMyPr,
            ..
        })
    ));

    // Not known (offline, not signed in yet): neither launched nor passed over for good.
    assert!(matches!(
        evaluate_event(&ev, &pr, &settings, None, false),
        Some(RuleMatch::Defer {
            plan: AutopilotPlan {
                rule: AutopilotRule::FixFailingCi,
                ..
            },
            outcome: AutopilotOutcome::DeferredUnknownUser,
            ..
        })
    ));
    assert!(AutopilotOutcome::DeferredUnknownUser.is_deferral());
    assert_eq!(authorship(&pr, Some("")), Authorship::Theirs);
    assert!(matches!(
        evaluate_event(&ev, &pr, &settings, Some("Sam"), false),
        Some(RuleMatch::Launch(AutopilotPlan {
            rule: AutopilotRule::FixFailingCi,
            writable_pr: true,
            ..
        }))
    ));
}

#[test]
fn auto_plan_p0_issue_and_auto_implement_easy_labeled_issue() {
    let settings = AutopilotSettings {
        enabled: true,
        auto_plan_high_priority_issues: true,
        auto_implement_label: Some("postil:auto".to_owned()),
        ..Default::default()
    };

    let critical = sample_issue("Crash on empty workspace", &["bug", "critical"]);
    assert!(matches!(
        evaluate_event(
            &sample_event(&critical, HubEventKind::IssueOpened),
            &critical,
            &settings,
            Some("alice"),
            false
        ),
        Some(RuleMatch::Launch(AutopilotPlan {
            rule: AutopilotRule::PlanIssue,
            lane: Lane::Hard,
            human_gate: true,
            ..
        }))
    ));

    let easy = sample_issue("Fix typo in tooltip", &["typo", "postil:auto"]);
    // Authorship is required for unattended writes: unknown defers, outsider skips, owner
    // launches on both IssueOpened and IssueUpdated.
    assert!(matches!(
        evaluate_event(
            &sample_event(&easy, HubEventKind::IssueOpened),
            &easy,
            &settings,
            None,
            false
        ),
        Some(RuleMatch::Defer {
            outcome: AutopilotOutcome::DeferredUnknownUser,
            ..
        })
    ));
    assert!(matches!(
        evaluate_event(
            &sample_event(&easy, HubEventKind::IssueOpened),
            &easy,
            &settings,
            Some("someone-else"),
            false
        ),
        Some(RuleMatch::Skip {
            outcome: AutopilotOutcome::SkippedNotMyIssue,
            ..
        })
    ));
    assert!(matches!(
        evaluate_event(
            &sample_event(&easy, HubEventKind::IssueUpdated),
            &easy,
            &settings,
            Some("alice"),
            false
        ),
        Some(RuleMatch::Launch(AutopilotPlan {
            rule: AutopilotRule::ImplementEasyIssue,
            lane: Lane::Easy,
            ..
        }))
    ));

    // Fork PRs are skipped for unattended auto-review.
    let mut fork_pr = sample_pr("outsider", &[], false);
    fork_pr.is_fork = true;

    let review_settings = AutopilotSettings {
        enabled: true,
        auto_review_prs: true,
        ..Default::default()
    };
    assert!(matches!(
        evaluate_event(
            &sample_event(&fork_pr, HubEventKind::PrOpened),
            &fork_pr,
            &review_settings,
            None,
            false
        ),
        Some(RuleMatch::Skip {
            outcome: AutopilotOutcome::SkippedForkPr,
            ..
        })
    ));
}

fn launched(mgr: &AutopilotManager, item: &HubItem, outcome: AutopilotOutcome) {
    mgr.record(
        item,
        AutopilotRecord {
            rule: AutopilotRule::ReviewPr,
            outcome,
            detail: String::new(),
            pipeline_id: None,
        },
    );
}

#[test]
fn notifications_follow_the_level_and_batch_into_one() {
    let pr = sample_pr("bob", &[], false);
    let failed = sample_event(&pr, HubEventKind::PrCiFailed);
    let updated = sample_event(&pr, HubEventKind::PrUpdated);

    assert_eq!(
        notification_for(std::slice::from_ref(&failed), NotificationLevel::Off),
        None
    );
    assert_eq!(notification_for(&[], NotificationLevel::All), None);
    assert_eq!(
        notification_for(
            std::slice::from_ref(&updated),
            NotificationLevel::HighSignal
        ),
        None,
        "an update is not high signal"
    );

    let (title, body) = notification_for(
        &[updated.clone(), failed.clone()],
        NotificationLevel::HighSignal,
    )
    .unwrap();
    assert_eq!(title, "Postil · postil");
    assert!(body.contains("#42 Fix worker"), "{body}");

    let (title, _) =
        notification_for(&[updated.clone(), failed.clone()], NotificationLevel::All).unwrap();
    assert_eq!(title, "Postil · 2 updates");

    // One that came already read is the engineer's own doing: not told, nor counted.
    let mut mine = sample_event(&pr, HubEventKind::PrReadyForReview);
    mine.read = true;
    assert_eq!(
        notification_for(std::slice::from_ref(&mine), NotificationLevel::All),
        None
    );

    let (title, body) = notification_for(&[mine, failed], NotificationLevel::All).unwrap();
    assert_eq!(title, "Postil · postil");
    assert!(body.starts_with("CI checks failing"), "{body}");
}

/// A new pull request that asks for the engineer's review is one piece of news, and leads.
#[test]
fn a_review_asked_leads_the_notification_and_is_counted_once() {
    let pr = sample_pr("alice", &[], false);
    let event = |kind| sample_event(&pr, kind);
    let asked = event(HubEventKind::PrReviewAsked);
    let opened = event(HubEventKind::PrOpened);
    let told = |events: &[HubEvent]| notification_for(events, NotificationLevel::All).unwrap();

    let (title, body) = told(&[opened.clone(), asked.clone()]);
    assert_eq!(title, "Postil · postil");
    assert!(body.starts_with("Your review was asked for"), "{body}");

    let mut other = opened;
    other.number += 1;
    let (title, body) = told(&[other, asked]);
    assert_eq!(title, "Postil · 2 updates");
    assert!(body.starts_with("Your review was asked for"), "{body}");
}

/// Comments are told in their own words, at the level that tells everything only.
#[test]
fn comments_are_told_when_everything_is() {
    let mut event = sample_event(&sample_pr("me", &[], false), HubEventKind::PrCommented);
    "@ann commented: \u{201c}Why?\u{201d}".clone_into(&mut event.summary);
    let told = |level| notification_for(std::slice::from_ref(&event), level);

    assert_eq!(told(NotificationLevel::HighSignal), None);
    let (_, body) = told(NotificationLevel::All).unwrap();
    assert!(body.starts_with("@ann commented: \u{201c}Why?"), "{body}");
}

/// A busy repository's skips fill the history: they go before a launch does, so the
/// launches made for a pull request still count, here and after a restart.
#[test]
fn skips_that_fill_the_history_do_not_push_out_its_launches() {
    let dir = crate::testing::TempDir::new("autopilot-history-launches");
    let file = dir.path().join("autopilot.json");
    let mgr = AutopilotManager::new(Some(file.clone()));
    let pr = sample_pr("bob", &[], false);
    launched(&mgr, &pr, AutopilotOutcome::Launched);

    let mut other = sample_pr("carol", &[], false);
    for number in 0..MAX_HISTORY_ENTRIES as u64 + 5 {
        other.number = 1000 + number;
        launched(&mgr, &other, AutopilotOutcome::SkippedNotMyPr);
    }

    assert_eq!(mgr.view(true, 0).entries.len(), MAX_HISTORY_ENTRIES);
    assert_eq!(mgr.launches_for(&pr, AutopilotRule::ReviewPr), 1);

    let reread = AutopilotManager::new(Some(file));
    assert!(reread.has_launched_revision(&pr, AutopilotRule::ReviewPr));

    let entries = reread.view(true, 0).entries;
    assert_eq!(entries.len(), MAX_HISTORY_ENTRIES);

    // The newest skips stay, the oldest went.
    assert_eq!(entries[0].number, 1000 + MAX_HISTORY_ENTRIES as u64 + 4);
}

#[test]
fn a_history_full_of_launches_still_keeps_what_waits_and_every_launch_still_counts() {
    let dir = crate::testing::TempDir::new("autopilot-history-full");
    let file = dir.path().join("autopilot.json");
    let mgr = AutopilotManager::new(Some(file.clone()));
    let mut pr = sample_pr("bob", &[], false);
    for number in 1..=MAX_HISTORY_ENTRIES as u64 {
        pr.number = number;
        launched(&mgr, &pr, AutopilotOutcome::Launched);
    }

    let mut waiting = pr.clone();
    waiting.number = 1000;
    let deferral = || AutopilotRecord {
        rule: AutopilotRule::ReviewPr,
        outcome: AutopilotOutcome::DeferredChecks,
        detail: String::new(),
        pipeline_id: None,
    };
    assert!(mgr.record(&waiting, deferral()));
    assert!(!mgr.record(&waiting, deferral()), "said once, not again");

    let first = mgr.first_recorded(
        &waiting,
        AutopilotRule::ReviewPr,
        AutopilotOutcome::DeferredChecks,
    );
    assert!(first.is_some(), "a hold has a start to run out from");

    // Launches that follow leave it there, up to the places kept.
    for number in 2000..2000 + MAX_HISTORY_ENTRIES as u64 {
        pr.number = number;
        launched(&mgr, &pr, AutopilotOutcome::Launched);
    }

    let reread = AutopilotManager::new(Some(file));
    let entries = reread.view(true, 0).entries;
    assert_eq!(entries.len(), MAX_HISTORY_ENTRIES);
    assert!(entries.iter().any(|entry| entry.number == waiting.number));

    // The oldest launch left the history, and is not made again.
    pr.number = 1;
    assert!(entries.iter().all(|entry| entry.number != pr.number));
    assert!(reread.has_launched_revision(&pr, AutopilotRule::ReviewPr));
    assert_eq!(reread.launches_for(&pr, AutopilotRule::ReviewPr), 1);
}

#[test]
fn a_full_history_keeps_its_places_for_launches_and_for_the_rest() {
    let mgr = AutopilotManager::new(None);
    let mut pr = sample_pr("bob", &[], false);
    let full = MAX_HISTORY_ENTRIES as u64;
    for number in 0..full {
        pr.number = number;
        launched(&mgr, &pr, AutopilotOutcome::SkippedNotMyPr);
        pr.number = full + number;
        launched(&mgr, &pr, AutopilotOutcome::Launched);
    }

    let entries = mgr.view(true, 0).entries;
    let numbers = |launches: bool| -> Vec<u64> {
        entries
            .iter()
            .filter(|entry| (entry.outcome == AutopilotOutcome::Launched) == launches)
            .map(|entry| entry.number)
            .collect()
    };
    let others = OTHER_ENTRIES_KEPT as u64;
    let newest_skips: Vec<u64> = (full - others..full).rev().collect();
    let newest_launches: Vec<u64> = (full + others..2 * full).rev().collect();
    assert_eq!(numbers(false), newest_skips);
    assert_eq!(numbers(true), newest_launches);
}

#[test]
fn the_history_is_kept_on_disk_capped_and_never_written_over_a_newer_file() {
    let dir = crate::testing::TempDir::new("autopilot-history");
    let file = dir.path().join("autopilot.json");
    let mgr = AutopilotManager::new(Some(file.clone()));
    let pr = sample_pr("bob", &[], false);
    launched(&mgr, &pr, AutopilotOutcome::Launched);

    let again = AutopilotManager::new(Some(file.clone()));
    assert!(again.has_launched_revision(&pr, AutopilotRule::ReviewPr));

    // A repeated deferral is recorded once; the history keeps the newest entries only.
    launched(&mgr, &pr, AutopilotOutcome::DeferredConcurrency);
    launched(&mgr, &pr, AutopilotOutcome::DeferredConcurrency);
    assert_eq!(mgr.view(true, 0).entries.len(), 2);

    let mut other = pr.clone();
    for revision in 0..MAX_HISTORY_ENTRIES + 5 {
        other.revision = format!("r{revision}");
        launched(&mgr, &other, AutopilotOutcome::Launched);
    }

    let reread = AutopilotManager::new(Some(file.clone()));
    assert_eq!(reread.view(true, 0).entries.len(), MAX_HISTORY_ENTRIES);

    // A file of an older version is no history, written over by the next save.
    let entry = serde_json::to_string(&reread.view(true, 0).entries[0]).unwrap();
    let older = HISTORY_VERSION - 1;
    std::fs::write(
        &file,
        format!("{{\"version\": {older}, \"entries\": [{entry}]}}"),
    )
    .unwrap();

    let replaced = AutopilotManager::new(Some(file.clone()));
    assert_eq!(replaced.view(true, 0).entries.len(), 0);
    launched(&replaced, &pr, AutopilotOutcome::DroppedPending);

    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(written["version"], HISTORY_VERSION);
    assert_eq!(written["entries"].as_array().unwrap().len(), 1);

    // A file of this version that does not parse is no history, written over by the next save:
    // not one from a newer Postil, which would be left alone for good.
    std::fs::write(
        &file,
        format!("{{\"version\": {HISTORY_VERSION}, \"entries\": 7}}"),
    )
    .unwrap();

    let spoiled = AutopilotManager::new(Some(file.clone()));
    assert_eq!(spoiled.view(true, 0).entries.len(), 0);
    launched(&spoiled, &pr, AutopilotOutcome::Launched);

    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(written["entries"].as_array().unwrap().len(), 1);

    // A file from a newer Postil is read as no history and left as it is.
    let newer = format!("{{\"version\": {}, \"entries\": []}}", HISTORY_VERSION + 1);
    std::fs::write(&file, &newer).unwrap();

    let guarded = AutopilotManager::new(Some(file.clone()));
    assert_eq!(guarded.view(true, 0).entries.len(), 0);
    launched(&guarded, &pr, AutopilotOutcome::Launched);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), newer);
}

#[test]
fn a_ci_log_fetched_already_is_waited_for_not_downloaded_again() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = crate::testing::TempDir::new("autopilot-ci-once");
    let gh = dir.path().join("gh");
    let (calls, hold) = (dir.path().join("calls"), dir.path().join("hold"));
    std::fs::write(&hold, "").unwrap();
    std::fs::write(
        &gh,
        format!(
            "#!/bin/sh\necho x >> '{}'\n{}\necho boom\n",
            calls.display(),
            crate::testing::wait_while_in_stub(&format!("[ -f '{}' ]", hold.display()))
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

    let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
    let hub = HubManager::new(
        None,
        scanner(),
        crate::memory::Memory::new(scanner()),
        std::sync::Arc::new(|| {}),
    );

    let repo_path = dir.path().join("repo").to_string_lossy().into_owned();
    std::fs::create_dir(&repo_path).unwrap();

    let mut pr = sample_pr("alice", &[], false);
    pr.repo_path.clone_from(&repo_path);
    hub.seed_snapshot(&repo_path, vec![pr.clone()]);

    let target = || CiTarget {
        repo_path: repo_path.clone(),
        number: pr.number,
        head_oid: "sha1".to_owned(),
        run_id: "9".to_owned(),
    };

    let search = std::ffi::OsString::from("/usr/bin:/bin");
    std::thread::scope(|scope| {
        let first = scope.spawn(|| target().fetch_and_cache(&gh, &search, &hub));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !calls.exists() {
            assert!(std::time::Instant::now() < deadline, "gh never ran");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let waiters_before = CI_FETCH_WAITERS.load(std::sync::atomic::Ordering::SeqCst);
        let second = scope.spawn(|| target().fetch_and_cache(&gh, &search, &hub));

        while CI_FETCH_WAITERS.load(std::sync::atomic::Ordering::SeqCst) <= waiters_before {
            assert!(
                std::time::Instant::now() < deadline,
                "second fetch never waited"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        std::fs::remove_file(&hold).unwrap();
        assert_eq!(first.join().unwrap().as_deref(), Some("boom"));
        assert_eq!(
            second.join().unwrap().as_deref(),
            Some("boom"),
            "the first's"
        );
    });

    let count = std::fs::read_to_string(&calls).unwrap().lines().count();
    assert_eq!(count, 1, "downloaded once");

    // Over: the next fetch downloads again.
    assert_eq!(
        target().fetch_and_cache(&gh, &search, &hub).as_deref(),
        Some("boom")
    );
    assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 2);
}

#[test]
fn autopilot_state_file_persists_launch_counts_and_pending_tombstones() {
    let dir = crate::testing::TempDir::new("autopilot-state-persist");
    let history_path = dir.path().join("autopilot.json");
    let mgr = AutopilotManager::new(Some(history_path.clone()));
    let pr = sample_pr("alice", &[], false);

    // Record MAX_CI_FIXES launches.
    for rev in 0..MAX_CI_FIXES {
        let mut item = pr.clone();
        item.revision = format!("rev-{rev}");
        mgr.record(
            &item,
            AutopilotRecord {
                rule: AutopilotRule::FixFailingCi,
                outcome: AutopilotOutcome::Launched,
                detail: format!("launch {rev}"),
                pipeline_id: None,
            },
        );
    }

    assert!(mgr.out_of_tries(&pr, AutopilotRule::FixFailingCi).is_some());

    // Queue a pending plan, then drain it and ensure cross-instance reload honors the tombstone.
    mgr.enqueue_pending(pr.clone(), plan(AutopilotRule::ReviewPr));

    let other = AutopilotManager::new(Some(history_path.clone()));
    assert_eq!(other.pending_len(), 1);

    let drained = mgr.take_pending();
    assert_eq!(drained.len(), 1);
    assert_eq!(other.pending_len(), 0);

    // After restart, launch counts survive in autopilot-state.json even if history is truncated.
    std::fs::write(&history_path, r#"{"version":1,"entries":[]}"#).unwrap();

    let reloaded = AutopilotManager::new(Some(history_path));
    assert_eq!(
        reloaded.launches_for(&pr, AutopilotRule::FixFailingCi),
        MAX_CI_FIXES
    );
    assert!(
        reloaded
            .out_of_tries(&pr, AutopilotRule::FixFailingCi)
            .is_some()
    );
}

#[test]
fn an_entry_waits_for_the_history_file_s_lock_to_be_written() {
    let dir = crate::testing::TempDir::new("autopilot-lock-held");
    let file = dir.path().join("autopilot.json");
    let mgr = AutopilotManager::new(Some(file.clone()));
    let mut first = sample_pr("bob", &[], false);
    first.number = 1;
    let mut second = first.clone();
    second.number = 2;

    // Another process holds the lock past the wait: nothing is written over its file.
    let held = crate::files::lock(&file.with_extension("lock")).unwrap();

    launched(&mgr, &first, AutopilotOutcome::Launched);
    assert!(!file.exists());
    assert!(mgr.has_launched_revision(&first, AutopilotRule::ReviewPr));
    drop(held);

    // The next entry, written under the lock, takes the first with it.
    launched(&mgr, &second, AutopilotOutcome::Launched);

    let reread = AutopilotManager::new(Some(file));
    assert_eq!(reread.view(true, 0).entries.len(), 2);
}

#[test]
fn two_processes_writing_the_history_keep_each_other_s_entries() {
    let dir = crate::testing::TempDir::new("autopilot-two-writers");
    let file = dir.path().join("autopilot.json");
    let (one, two) = (
        AutopilotManager::new(Some(file.clone())),
        AutopilotManager::new(Some(file.clone())),
    );

    let mut first = sample_pr("bob", &[], false);
    first.number = 1;
    let mut second = first.clone();
    second.number = 2;
    launched(&one, &first, AutopilotOutcome::Launched);

    // Before writing anything of its own, the second knows the first's launch.
    assert!(two.has_launched_revision(&first, AutopilotRule::ReviewPr));
    assert!(!two.has_launched_revision(&second, AutopilotRule::ReviewPr));
    launched(&two, &second, AutopilotOutcome::Launched);

    // The second writer read the first's launch back in, and knows it was made.
    assert!(two.has_launched_revision(&first, AutopilotRule::ReviewPr));

    let reread = AutopilotManager::new(Some(file.clone()));
    let numbers: Vec<u64> = reread
        .view(true, 0)
        .entries
        .iter()
        .map(|e| e.number)
        .collect();
    assert_eq!(numbers.len(), 2, "{numbers:?}");
    assert!(numbers.contains(&1) && numbers.contains(&2), "{numbers:?}");

    // The first writes again: the second's entry stays, and nothing is doubled.
    launched(&one, &first, AutopilotOutcome::Failed);

    let reread = AutopilotManager::new(Some(file));
    assert_eq!(reread.view(true, 0).entries.len(), 3);
}

/// Two windows told of the same change defer the same review: the history says so once, in
/// whichever order and from however many threads they record it.
#[test]
fn the_same_deferral_from_two_windows_or_threads_is_recorded_once() {
    let dir = crate::testing::TempDir::new("autopilot-deferred-twice");
    let file = dir.path().join("autopilot.json");
    let (one, two) = (
        AutopilotManager::new(Some(file.clone())),
        AutopilotManager::new(Some(file.clone())),
    );

    let pr = sample_pr("bob", &[], false);
    let deferred = || AutopilotRecord {
        rule: AutopilotRule::ReviewPr,
        outcome: AutopilotOutcome::DeferredChecks,
        detail: "Deferred: PR #1's checks are still running".to_owned(),
        pipeline_id: None,
    };

    // The second window has read the file already, before the first records.
    assert_eq!(two.view(true, 0).entries.len(), 0);
    assert!(one.record(&pr, deferred()));
    assert!(
        !two.record(&pr, deferred()),
        "the first window's entry is read in"
    );

    let reread = AutopilotManager::new(Some(file.clone()));
    assert_eq!(reread.view(true, 0).entries.len(), 1);

    // One window's threads at once (the ready event and the queue's retry).
    let mut other = pr.clone();
    other.number += 1;

    let shared = std::sync::Arc::new(AutopilotManager::new(Some(file.clone())));
    let recorded: usize = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let shared = std::sync::Arc::clone(&shared);
                let other = &other;
                scope.spawn(move || usize::from(shared.record(other, deferred())))
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).sum()
    });
    assert_eq!(recorded, 1);

    let reread = AutopilotManager::new(Some(file));
    assert_eq!(reread.view(true, 0).entries.len(), 2);
}

#[test]
fn the_gh_user_is_asked_once_and_a_failure_is_retried_later() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = crate::testing::TempDir::new("autopilot-gh-user");
    let gh = dir.path().join("gh");
    let calls = dir.path().join("calls");
    std::fs::write(
        &gh,
        format!(
            "#!/bin/sh\necho x >> '{}'\n[ -f '{dir}/out' ] || exit 1\nread -r login < '{dir}/out'\necho \"${{login:-octocat}}\"\n",
            calls.display(),
            dir = dir.path().display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();

    let path = dir.path().as_os_str().to_owned();
    let agents = crate::agents::Scanner::new(move || path.clone());
    let mgr = AutopilotManager::new(None);
    let count = || {
        std::fs::read_to_string(&calls)
            .unwrap_or_default()
            .lines()
            .count()
    };

    assert_eq!(
        mgr.cached_gh_user(&agents, dir.path(), "github.com"),
        None,
        "signed out"
    );
    assert_eq!(mgr.cached_gh_user(&agents, dir.path(), "github.com"), None);
    assert_eq!(count(), 1, "a failure stands for a while");

    std::fs::write(dir.path().join("out"), "").unwrap();
    lock(&mgr.state).gh_users.insert(
        "github.com".to_owned(),
        GhUserCache::Unavailable(
            std::time::Instant::now()
                .checked_sub(GH_USER_RETRY)
                .unwrap(),
        ),
    );
    assert_eq!(
        mgr.cached_gh_user(&agents, dir.path(), "github.com")
            .as_deref(),
        Some("octocat")
    );
    assert_eq!(
        mgr.cached_gh_user(&agents, dir.path(), "github.com")
            .as_deref(),
        Some("octocat")
    );
    assert_eq!(count(), 2, "a name found is kept");
    assert_eq!(mgr.known_gh_user("github.com").as_deref(), Some("octocat"));
    assert_eq!(mgr.known_gh_user("ghe.example"), None);

    // A while later it is asked again: the engineer may have signed in as another.
    std::fs::write(dir.path().join("out"), "hubot\n").unwrap();
    lock(&mgr.state).gh_users.insert(
        "github.com".to_owned(),
        GhUserCache::Found(
            "octocat".to_owned(),
            std::time::Instant::now().checked_sub(GH_USER_KEPT).unwrap(),
        ),
    );

    let got = mgr.cached_gh_user(&agents, dir.path(), "github.com");
    assert_eq!(got.as_deref(), Some("hubot"));
    assert_eq!(count(), 3);
}

#[test]
fn deduplication_ledger_blocks_repeat_launch_for_same_revision() {
    let mgr = AutopilotManager::new(None);
    let pr = sample_pr("bob", &[], false);
    assert!(!mgr.has_launched_revision(&pr, AutopilotRule::ReviewPr));

    mgr.record(
        &pr,
        AutopilotRecord {
            rule: AutopilotRule::ReviewPr,
            outcome: AutopilotOutcome::Launched,
            detail: "started".to_owned(),
            pipeline_id: Some("R1".to_owned()),
        },
    );
    assert!(mgr.has_launched_revision(&pr, AutopilotRule::ReviewPr));
    assert!(!mgr.has_launched_revision(&pr, AutopilotRule::FixFailingCi));
}

#[test]
fn launches_are_counted_per_item_and_rule_across_revisions_and_processes() {
    let dir = crate::testing::TempDir::new("autopilot-launch-count");
    let file = dir.path().join("autopilot.json");
    let (one, two) = (
        AutopilotManager::new(Some(file.clone())),
        AutopilotManager::new(Some(file)),
    );

    let mut pr = sample_pr("bob", &[], false);
    let mut other = pr.clone();
    other.number += 1;
    for head in ["a", "b"] {
        pr.revision = head.to_owned();
        launched(&one, &pr, AutopilotOutcome::Launched);
    }

    launched(&one, &pr, AutopilotOutcome::Failed);
    launched(&one, &other, AutopilotOutcome::Launched);
    assert_eq!(two.launches_for(&pr, AutopilotRule::ReviewPr), 2);
    assert_eq!(two.launches_for(&pr, AutopilotRule::FixFailingCi), 0);

    // Only a CI fix runs out of tries, and only once it has had them all.
    assert_eq!(two.out_of_tries(&pr, AutopilotRule::FixFailingCi), None);
    launched(&one, &pr, AutopilotOutcome::Launched);
    assert_eq!(two.launches_for(&pr, AutopilotRule::ReviewPr), MAX_CI_FIXES);
    assert_eq!(two.out_of_tries(&pr, AutopilotRule::ReviewPr), None);

    let mut elsewhere = pr.clone();
    elsewhere.repo_path = "/elsewhere".to_owned();
    assert_eq!(two.launches_for(&elsewhere, AutopilotRule::ReviewPr), 0);

    let mut issue = pr.clone();
    issue.kind = WorkKind::Issue;
    assert_eq!(two.launches_for(&issue, AutopilotRule::ReviewPr), 0);
}

fn plan(rule: AutopilotRule) -> AutopilotPlan {
    AutopilotPlan {
        rule,
        lane: Lane::Easy,
        writable_pr: false,
        human_gate: false,
        reason: String::new(),
    }
}

#[test]
fn a_deferred_plan_applies_while_what_planned_it_stands() {
    let settings = AutopilotSettings {
        enabled: true,
        auto_review_prs: true,
        auto_fix_my_failing_ci: true,
        auto_plan_high_priority_issues: true,
        auto_implement_label: Some("postil:auto".to_owned()),
        ignore_labels: vec!["wontfix".to_owned()],
        ..Default::default()
    };
    let applies = |pending: &PendingAutopilot, now: &HubItem| {
        pending_still_applies(pending, now, &settings, false)
    };

    let mut pr = sample_pr("alice", &[], false);
    pr.checks_state = Some("failing".to_owned());
    pr.head_oid = Some("abc".to_owned());
    pr.settled_checks = crate::hub::SettledChecks::of(Some("failing"), pr.head_oid.as_ref());

    let pending = |item: &HubItem, rule| PendingAutopilot {
        item: item.clone(),
        plan: plan(rule),
        queued_at: 0,
        since: 0,
    };
    let review = pending(&pr, AutopilotRule::ReviewPr);
    let fix = pending(&pr, AutopilotRule::FixFailingCi);

    assert!(applies(&review, &pr));
    assert!(applies(&fix, &pr));

    let mut passing = pr.clone();
    passing.checks_state = Some("passing".to_owned());
    passing.settled_checks = crate::hub::SettledChecks::of(Some("passing"), pr.head_oid.as_ref());
    assert!(applies(&review, &passing), "a review still applies");
    assert!(!applies(&fix, &passing), "a rerun passed");

    // A rerun under way: the checks last settled failing, and the fix still stands.
    let mut rerunning = pr.clone();
    rerunning.checks_state = Some("pending".to_owned());
    assert!(applies(&fix, &rerunning), "a rerun under way");

    // A comment moves the revision on, not the commit: no new event would plan either.
    let mut commented = pr.clone();
    commented.revision = format!("{}-new", pr.revision);
    assert!(applies(&review, &commented));
    assert!(applies(&fix, &commented));

    let mut pushed = commented.clone();
    pushed.head_oid = Some("def".to_owned());
    assert!(!applies(&review, &pushed), "the new commit plans its own");
    assert!(!applies(&fix, &pushed), "its own failure comes");

    let mut unknown = pr.clone();
    unknown.head_oid = None;
    assert!(!applies(&review, &unknown));
    assert!(!applies(&fix, &unknown));

    let mut drafted = pr.clone();
    drafted.is_draft = true;
    assert!(!applies(&review, &drafted));

    let mut ignored = commented.clone();
    ignored.labels.push("wontfix".to_owned());
    assert!(!applies(&review, &ignored));
    assert!(!applies(&fix, &ignored));

    // An issue's plan stands while the rule still picks the issue, whatever else changed.
    let easy = sample_issue("Fix typo in tooltip", &["typo", "postil:auto"]);
    let implement = pending(&easy, AutopilotRule::ImplementEasyIssue);
    let mut edited = easy.clone();
    edited.revision = format!("{}-new", easy.revision);
    assert!(applies(&implement, &edited));

    let mut unlabeled = edited.clone();
    unlabeled.labels.retain(|label| label != "postil:auto");
    assert!(!applies(&implement, &unlabeled));

    let critical = sample_issue("Crash on empty workspace", &["bug", "critical"]);
    let plan_it = pending(&critical, AutopilotRule::PlanIssue);
    assert!(applies(&plan_it, &critical));
    assert!(!applies(&plan_it, &easy), "the rule no longer picks it");

    let mut ignored = critical.clone();
    ignored.labels.push("wontfix".to_owned());
    assert!(!applies(&plan_it, &ignored));

    // A rule turned off since drops what it queued.
    let off = AutopilotSettings {
        auto_review_prs: false,
        auto_fix_my_failing_ci: false,
        auto_plan_high_priority_issues: false,
        auto_implement_label: None,
        ..settings.clone()
    };
    for (pending, now) in [
        (&review, &pr),
        (&fix, &pr),
        (&implement, &easy),
        (&plan_it, &critical),
    ] {
        assert!(pending_still_applies(pending, now, &settings, false));
        assert!(
            !pending_still_applies(pending, now, &off, false),
            "{:?}",
            pending.plan.rule
        );
    }
}

#[test]
fn only_quota_and_concurrency_defer_a_plan() {
    assert!(AutopilotOutcome::DeferredQuota.is_deferral());
    assert!(AutopilotOutcome::DeferredConcurrency.is_deferral());
    assert!(AutopilotOutcome::DeferredPlanGate.is_deferral());
    for outcome in [
        AutopilotOutcome::Launched,
        AutopilotOutcome::Failed,
        AutopilotOutcome::SkippedIgnoredLabel,
    ] {
        assert!(!outcome.is_deferral(), "{outcome:?}");
    }
}

/// The entry names the plan to answer, so behind another plan than before it is news.
#[test]
fn a_plan_behind_another_plan_than_before_is_recorded_again() {
    let mgr = AutopilotManager::new(None);
    let mut issue = sample_pr("alice", &[], false);
    issue.kind = WorkKind::Issue;
    let behind = |number: u64| {
        mgr.record(
            &issue,
            AutopilotRecord {
                rule: AutopilotRule::PlanIssue,
                outcome: AutopilotOutcome::DeferredPlanGate,
                detail: format!("Deferred: the plan of #{number} waits for your approval first"),
                pipeline_id: None,
            },
        );

        mgr.view(true, 0).entries.len()
    };

    assert_eq!(behind(12), 1);
    assert_eq!(behind(12), 1, "the same plan still");
    assert_eq!(behind(13), 2);
}

#[test]
fn a_repeated_deferral_is_recorded_once_per_item_revision_and_rule() {
    let mgr = AutopilotManager::new(None);
    let pr = sample_pr("alice", &[], false);
    let defer = |item: &HubItem, rule| {
        mgr.record(
            item,
            AutopilotRecord {
                rule,
                outcome: AutopilotOutcome::DeferredQuota,
                detail: String::new(),
                pipeline_id: None,
            },
        );
    };

    let count = || mgr.view(true, 0).entries.len();

    defer(&pr, AutopilotRule::ReviewPr);
    defer(&pr, AutopilotRule::ReviewPr);
    assert_eq!(count(), 1, "the same deferral again");

    // Each differing part makes it another item's or another rule's deferral.
    defer(&pr, AutopilotRule::FixFailingCi);
    assert_eq!(count(), 2);

    let mut other = pr.clone();
    other.number += 1;
    defer(&other, AutopilotRule::ReviewPr);
    assert_eq!(count(), 3);

    let mut elsewhere = pr.clone();
    elsewhere.repo_path = "/tmp/other".to_owned();
    defer(&elsewhere, AutopilotRule::ReviewPr);
    assert_eq!(count(), 4);

    let mut pushed = pr.clone();
    pushed.revision = format!("{}-new", pr.revision);
    defer(&pushed, AutopilotRule::ReviewPr);
    assert_eq!(count(), 5);

    let mut issue = pr.clone();
    issue.kind = WorkKind::Issue;
    defer(&issue, AutopilotRule::ReviewPr);
    assert_eq!(count(), 6);

    // After another outcome for the same plan, the deferral is news again.
    launched(&mgr, &pr, AutopilotOutcome::Failed);
    defer(&pr, AutopilotRule::ReviewPr);
    assert_eq!(count(), 8);
}

/// The pause is saved with the queue: a restart, or another window, finds it paused until
/// Resume, and a change of the queue in another window does not undo it.
#[test]
fn a_pause_is_saved_until_it_is_resumed() {
    let dir = crate::testing::TempDir::new("autopilot-pause-saved");
    let history_path = dir.path().join("autopilot-history.json");
    let mgr = AutopilotManager::new(Some(history_path.clone()));
    let elsewhere = AutopilotManager::new(Some(history_path.clone()));

    assert!(!mgr.is_paused());
    mgr.set_paused(true);
    mgr.enqueue_pending(
        sample_pr("alice", &[], false),
        plan(AutopilotRule::ReviewPr),
    );

    let restarted = AutopilotManager::new(Some(history_path.clone()));
    assert!(restarted.is_paused(), "a restart while paused stays paused");
    assert!(restarted.view(true, 0).paused);
    assert_eq!(restarted.pending_len(), 1);

    let mut other = sample_pr("bob", &[], false);
    other.number = 2;
    elsewhere.enqueue_pending(other, plan(AutopilotRule::ReviewPr));
    assert!(elsewhere.is_paused(), "paused in a window open before");
    assert!(mgr.is_paused(), "a queue saved elsewhere keeps the pause");
    assert!(AutopilotManager::new(Some(history_path.clone())).is_paused());

    restarted.set_paused(false);
    assert!(!mgr.is_paused(), "resumed in another window");

    let resumed = AutopilotManager::new(Some(history_path));
    assert!(!resumed.is_paused(), "Resume is saved too");
    assert_eq!(resumed.pending_len(), 2);
}

/// A state file of version 1, from before the pause was saved, keeps its queue and reads as
/// not paused; one of a newer version is not written over by a pause.
#[test]
fn a_state_file_of_another_version_and_the_pause() {
    let dir = crate::testing::TempDir::new("autopilot-pause-versions");
    let history_path = dir.path().join("autopilot-history.json");
    let state_path = state_file_for(&history_path);

    AutopilotManager::new(Some(history_path.clone())).enqueue_pending(
        sample_pr("alice", &[], false),
        plan(AutopilotRule::ReviewPr),
    );

    let mut old: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(old["version"], STATE_VERSION);
    old["version"] = serde_json::json!(1);
    old.as_object_mut().unwrap().remove("paused");
    std::fs::write(&state_path, old.to_string()).unwrap();

    let upgraded = AutopilotManager::new(Some(history_path.clone()));
    assert!(!upgraded.is_paused());
    assert_eq!(upgraded.pending_len(), 1, "the queue is kept");
    upgraded.set_paused(true);

    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&state_path).unwrap()).unwrap();
    assert_eq!(saved["version"], STATE_VERSION);
    assert_eq!(saved["paused"], true);
    assert_eq!(saved["pending"].as_array().unwrap().len(), 1);

    let newer = r#"{"version":99,"paused":false}"#;
    std::fs::write(&state_path, newer).unwrap();

    let mgr = AutopilotManager::new(Some(history_path));
    mgr.set_paused(true);
    assert!(mgr.is_paused(), "paused in this window at least");
    assert_eq!(std::fs::read_to_string(&state_path).unwrap(), newer);
}

#[test]
fn the_pending_queue_says_whether_anything_waits_until_it_is_taken() {
    let mgr = AutopilotManager::new(None);
    assert!(!mgr.has_pending());
    mgr.enqueue_pending(
        sample_pr("alice", &[], false),
        plan(AutopilotRule::ReviewPr),
    );
    assert!(mgr.has_pending());
    assert_eq!(mgr.take_pending().len(), 1);
    assert!(!mgr.has_pending());

    // Full: the oldest gives way, and the history says so.
    for number in 0..=MAX_PENDING_ENTRIES as u64 {
        let mut pr = sample_pr("alice", &[], false);
        pr.number = number + 1;
        mgr.enqueue_pending(pr, plan(AutopilotRule::ReviewPr));
    }

    let waiting = mgr.take_pending();
    assert_eq!(waiting.len(), MAX_PENDING_ENTRIES);
    assert_eq!(waiting[0].item.number, 2, "the first queued went");

    let entries = mgr.view(true, 0).entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].outcome, AutopilotOutcome::DroppedPending);
    assert_eq!(entries[0].number, 1);

    // A pull request pushed to while its review waits: the newer plan takes the older's
    // place, and the others stay.
    let other = sample_pr("bob", &[], false);
    mgr.enqueue_pending(other, plan(AutopilotRule::ReviewPr));

    let mut pushed = sample_pr("alice", &[], false);
    pushed.number = 77;
    for push in 0..=MAX_PENDING_ENTRIES {
        pushed.revision = format!("rev-{push}");
        mgr.enqueue_pending(pushed.clone(), plan(AutopilotRule::ReviewPr));
    }

    let waiting = mgr.take_pending();
    assert_eq!(waiting.len(), 2);
    assert_eq!(
        waiting[1].item.revision,
        format!("rev-{MAX_PENDING_ENTRIES}")
    );
    assert_eq!(mgr.view(true, 0).entries.len(), 1, "nothing dropped");
}

#[test]
fn conflicting_prs_and_decision_labels_are_skipped_by_writable_rules() {
    let settings = AutopilotSettings {
        enabled: true,
        auto_fix_my_failing_ci: true,
        auto_implement_label: Some("postil:auto".to_owned()),
        ..AutopilotSettings::default()
    };

    let mut conflicting = sample_pr("alice", &[], false);
    conflicting.mergeable = Some("CONFLICTING".to_owned());
    assert!(matches!(
        evaluate_event(
            &sample_event(&conflicting, HubEventKind::PrCiFailed),
            &conflicting,
            &settings,
            Some("alice"),
            false,
        ),
        Some(RuleMatch::Skip {
            rule: AutopilotRule::FixFailingCi,
            outcome: AutopilotOutcome::SkippedConflictingPr,
            ..
        })
    ));

    let decision_pr = sample_pr("alice", &["needs-decision"], false);
    assert!(matches!(
        evaluate_event(
            &sample_event(&decision_pr, HubEventKind::PrCiFailed),
            &decision_pr,
            &settings,
            Some("alice"),
            false,
        ),
        Some(RuleMatch::Skip {
            rule: AutopilotRule::FixFailingCi,
            outcome: AutopilotOutcome::SkippedNeedsDecision,
            ..
        })
    ));

    // Even without forcing recommended_lane = Easy, a real evaluated issue carrying both
    // the auto-implement label and a decision label records `SkippedNeedsDecision`.
    let decision_issue = sample_issue("Fix typo in tooltip", &["postil:auto", "typo", "question"]);
    assert_ne!(decision_issue.recommended_lane, Lane::Easy);
    assert!(matches!(
        evaluate_event(
            &sample_event(&decision_issue, HubEventKind::IssueOpened),
            &decision_issue,
            &settings,
            Some("alice"),
            false,
        ),
        Some(RuleMatch::Skip {
            rule: AutopilotRule::ImplementEasyIssue,
            outcome: AutopilotOutcome::SkippedNeedsDecision,
            ..
        })
    ));

    // A queued CI fix drops if the PR later develops merge conflicts or gains a decision label.
    let mut pr_now = sample_pr("alice", &[], false);
    pr_now.settled_checks = Some(crate::hub::SettledChecks {
        state: "failing".to_owned(),
        head_oid: pr_now.head_oid.clone(),
    });
    let queued_ci = PendingAutopilot {
        item: pr_now.clone(),
        plan: plan(AutopilotRule::FixFailingCi),
        queued_at: 0,
        since: 0,
    };
    assert!(pending_still_applies(&queued_ci, &pr_now, &settings, false));
    pr_now.mergeable = Some("CONFLICTING".to_owned());
    assert!(!pending_still_applies(
        &queued_ci, &pr_now, &settings, false
    ));
    pr_now.mergeable = Some("MERGEABLE".to_owned());
    pr_now.labels.push("rfc".to_owned());
    assert!(!pending_still_applies(
        &queued_ci, &pr_now, &settings, false
    ));
}

/// An urgent issue is planned only when the signed-in user opened it: one of someone else's is
/// passed over, and one that comes before the user is known waits.
#[test]
fn only_my_urgent_issues_are_planned() {
    let settings = AutopilotSettings {
        enabled: true,
        auto_plan_high_priority_issues: true,
        ..AutopilotSettings::default()
    };
    let critical = sample_issue("Crash on empty workspace", &["bug", "critical"]);
    let evaluate = |me| {
        let event = sample_event(&critical, HubEventKind::IssueOpened);

        evaluate_event(&event, &critical, &settings, me, false)
    };

    assert!(matches!(
        evaluate(Some("Alice")),
        Some(RuleMatch::Launch(_))
    ));
    assert!(matches!(
        evaluate(Some("bob")),
        Some(RuleMatch::Skip {
            rule: AutopilotRule::PlanIssue,
            outcome: AutopilotOutcome::SkippedNotMyIssue,
            ..
        })
    ));
    assert!(matches!(
        evaluate(None),
        Some(RuleMatch::Defer {
            plan: AutopilotPlan {
                rule: AutopilotRule::PlanIssue,
                ..
            },
            outcome: AutopilotOutcome::DeferredUnknownUser,
            ..
        })
    ));
}

#[test]
fn plan_issue_triggers_on_upgrade_update_and_is_capped_at_once_per_issue() {
    let settings = AutopilotSettings {
        enabled: true,
        auto_plan_high_priority_issues: true,
        ..AutopilotSettings::default()
    };

    let upgraded = sample_issue("Regression in cache", &["p1", "bug"]);
    assert_eq!(upgraded.priority, Priority::P1);
    assert!(matches!(
        evaluate_event(
            &sample_event(&upgraded, HubEventKind::IssueUpdated),
            &upgraded,
            &settings,
            Some("alice"),
            false,
        ),
        Some(RuleMatch::Launch(AutopilotPlan {
            rule: AutopilotRule::PlanIssue,
            lane: Lane::Hard,
            human_gate: true,
            ..
        }))
    ));

    let mgr = AutopilotManager::new(None);
    assert!(!mgr.already_launched_for_item(&upgraded, AutopilotRule::PlanIssue));
    mgr.record(
        &upgraded,
        AutopilotRecord {
            rule: AutopilotRule::PlanIssue,
            outcome: AutopilotOutcome::Launched,
            detail: "planned".to_owned(),
            pipeline_id: Some("R1".to_owned()),
        },
    );

    // Even on a brand-new revision (e.g. a later comment), already_launched_for_item prevents
    // re-planning.
    let mut commented = upgraded;
    commented.revision = "2026-12-14T12:00:00Z".to_owned();
    assert!(!mgr.has_launched_revision(&commented, AutopilotRule::PlanIssue));
    assert!(mgr.already_launched_for_item(&commented, AutopilotRule::PlanIssue));

    // ImplementEasyIssue is also capped at once per issue across later comments/edits.
    let easy = sample_issue("Fix typo in tooltip", &["postil:auto", "typo"]);
    assert!(!mgr.already_launched_for_item(&easy, AutopilotRule::ImplementEasyIssue));
    mgr.record(
        &easy,
        AutopilotRecord {
            rule: AutopilotRule::ImplementEasyIssue,
            outcome: AutopilotOutcome::Launched,
            detail: "implemented".to_owned(),
            pipeline_id: Some("R2".to_owned()),
        },
    );

    let mut commented_easy = easy;
    commented_easy.revision = "2026-12-14T13:00:00Z".to_owned();
    assert!(!mgr.has_launched_revision(&commented_easy, AutopilotRule::ImplementEasyIssue));
    assert!(mgr.already_launched_for_item(&commented_easy, AutopilotRule::ImplementEasyIssue));
}

#[test]
fn what_came_of_a_pipeline_s_step_is_recorded_about_the_item_it_was_launched_for() {
    let dir = crate::testing::TempDir::new("autopilot-step");
    let mgr = AutopilotManager::new(None);
    let mut issue = sample_issue("Fix the typo", &["postil:auto"]);
    issue.repo_path = dir.path().to_string_lossy().into_owned();
    mgr.record(
        &issue,
        AutopilotRecord {
            rule: AutopilotRule::ImplementEasyIssue,
            outcome: AutopilotOutcome::Launched,
            detail: "started".to_owned(),
            pipeline_id: Some("R4".to_owned()),
        },
    );

    // A deferral that names the same pipeline is no launch of it.
    let step = |repo: &Path, pipeline: &str| {
        mgr.record_step(
            repo,
            pipeline,
            AutopilotOutcome::OpenedPullRequest,
            "Opened the draft pull request".to_owned(),
        )
    };
    assert!(!step(dir.path(), "R5"), "no launch of that pipeline");

    let elsewhere = crate::testing::TempDir::new("autopilot-step-elsewhere");
    assert!(!step(elsewhere.path(), "R4"), "another repository's R4");
    assert_eq!(mgr.view(true, 0).entries.len(), 1);

    // By another way to the same folder too.
    let other_way = dir.path().join(".");
    assert!(step(&other_way, "R4"));

    let entries = mgr.view(true, 0).entries;
    assert_eq!(entries.len(), 2);

    let (recorded, launched) = (&entries[0], &entries[1]);
    assert_eq!(recorded.outcome, AutopilotOutcome::OpenedPullRequest);
    assert_eq!(recorded.detail, "Opened the draft pull request");
    assert_eq!(recorded.rule, AutopilotRule::ImplementEasyIssue);
    assert_eq!(recorded.pipeline_id.as_deref(), Some("R4"));
    assert_eq!(
        (&recorded.repo_path, &recorded.repo_name, recorded.kind),
        (&launched.repo_path, &launched.repo_name, launched.kind)
    );
    assert_eq!(
        (recorded.number, &recorded.title, &recorded.revision),
        (issue.number, &issue.title, &issue.revision)
    );
    assert_ne!(recorded.id, launched.id);

    // Its end told again, by another window or start, is not recorded twice, whatever it
    // says; a launch entry of the same pipeline is no end of its step.
    assert!(!step(dir.path(), "R4"));
    assert!(!mgr.record_step(
        dir.path(),
        "R4",
        AutopilotOutcome::Failed,
        "Could not open".to_owned()
    ));
    assert_eq!(mgr.view(true, 0).entries.len(), 2);

    // It is no launch: the issue was launched for once.
    assert_eq!(
        mgr.launches_for(&issue, AutopilotRule::ImplementEasyIssue),
        1
    );

    // None of the outcomes of a step waits in the queue.
    for outcome in [
        AutopilotOutcome::OpenedPullRequest,
        AutopilotOutcome::PushedFix,
        AutopilotOutcome::SkippedPullRequest,
    ] {
        assert!(!outcome.is_deferral(), "{outcome:?}");
    }
}

#[test]
fn a_review_waits_for_a_fix_that_is_coming_and_not_for_one_that_would_be() {
    let on = AutopilotSettings {
        enabled: true,
        auto_review_prs: true,
        auto_fix_my_failing_ci: true,
        ignore_labels: vec!["wontfix".to_owned()],
        ..Default::default()
    };

    let mut pr = sample_pr("alice", &[], false);
    pr.checks_state = Some("failing".to_owned());
    pr.settled_checks = hub::SettledChecks::of(Some("failing"), pr.head_oid.as_ref());

    let coming = ReviewContext {
        fix_coming: true,
        ..ReviewContext::default()
    };
    assert_eq!(
        review_waits(&pr, &on, Some("alice"), coming),
        Some(ReviewWaits::ForTheFix)
    );

    // Whoever's it is: the fix is there.
    assert_eq!(
        review_waits(&pr, &on, Some("bob"), coming),
        Some(ReviewWaits::ForTheFix)
    );

    // Failing, and no fix coming (one ran, was refused, or the rule came on after): no wait.
    for me in [Some("alice"), None, Some("bob")] {
        assert_eq!(review_waits(&pr, &on, me, ReviewContext::default()), None);
    }

    assert!(AutopilotOutcome::DeferredCiFix.is_deferral());
    assert!(AutopilotOutcome::DeferredChecks.is_deferral());

    // The rule is off, or the item is an issue.
    let off = AutopilotSettings {
        auto_fix_my_failing_ci: false,
        ..on.clone()
    };
    assert_eq!(review_waits(&pr, &off, Some("alice"), coming), None);

    let mut issue = pr.clone();
    issue.kind = WorkKind::Issue;
    assert_eq!(review_waits(&issue, &on, Some("alice"), coming), None);
}

#[test]
fn a_review_waits_for_starting_checks_the_rule_would_fix_for_the_hold_at_most() {
    let on = AutopilotSettings {
        enabled: true,
        auto_review_prs: true,
        auto_fix_my_failing_ci: true,
        ignore_labels: vec!["wontfix".to_owned()],
        ..Default::default()
    };

    let starting = || {
        let mut pr = sample_pr("alice", &[], false);
        pr.checks_state = Some("pending".to_owned());
        pr
    };

    let now = 10_000;
    let fresh = ReviewContext {
        now,
        ..ReviewContext::default()
    };

    let pr = starting();
    assert_eq!(
        review_waits(&pr, &on, Some("alice"), fresh),
        Some(ReviewWaits::ForItsChecks)
    );

    // Whose it is not known yet: a fix may come.
    assert_eq!(
        review_waits(&pr, &on, None, fresh),
        Some(ReviewWaits::ForItsChecks)
    );
    assert_eq!(review_waits(&pr, &on, Some("bob"), fresh), None);

    // Settling: marked ready here, and no fetch has shown what that started.
    let mut told_passing = starting();
    told_passing.checks_state = Some("passing".to_owned());

    let settling = ReviewContext {
        settling: true,
        ..fresh
    };
    assert_eq!(
        review_waits(&told_passing, &on, Some("alice"), settling),
        Some(ReviewWaits::ForItsChecks)
    );
    assert_eq!(review_waits(&told_passing, &on, Some("alice"), fresh), None);

    // The hold ends, past checks that run ten minutes.
    let held = |since: u64| ReviewContext {
        held_since: Some(since),
        ..fresh
    };
    assert_eq!(
        review_waits(&pr, &on, Some("alice"), held(now - 10 * 60)),
        Some(ReviewWaits::ForItsChecks)
    );
    assert_eq!(
        review_waits(&pr, &on, Some("alice"), held(now - CHECKS_HOLD_SECS + 1)),
        Some(ReviewWaits::ForItsChecks)
    );
    assert_eq!(
        review_waits(&pr, &on, Some("alice"), held(now - CHECKS_HOLD_SECS)),
        None
    );

    // Pull requests the rule leaves alone, and the rule off.
    let mut fork = starting();
    fork.is_fork = true;

    let mut conflicting = starting();
    conflicting.mergeable = Some("CONFLICTING".to_owned());

    let mut ignored = starting();
    ignored.labels = vec!["wontfix".to_owned()];

    let mut decision = starting();
    decision.labels = vec!["needs-decision".to_owned()];
    assert!(hub::decision_label_match(&decision.labels).is_some());
    for (why, item) in [
        ("fork", fork),
        ("conflicting", conflicting),
        ("ignored", ignored),
        ("decision", decision),
    ] {
        assert_eq!(
            review_waits(&item, &on, Some("alice"), fresh),
            None,
            "{why}"
        );
    }

    let off = AutopilotSettings {
        auto_fix_my_failing_ci: false,
        ..on.clone()
    };
    assert_eq!(review_waits(&pr, &off, Some("alice"), fresh), None);
}

#[test]
fn a_plan_in_the_queue_is_found_by_its_rule_and_item() {
    let mgr = AutopilotManager::new(None);
    let pr = sample_pr("alice", &[], false);
    assert!(!mgr.is_pending(&pr, AutopilotRule::FixFailingCi));
    mgr.enqueue_pending(pr.clone(), plan(AutopilotRule::FixFailingCi));
    assert!(mgr.is_pending(&pr, AutopilotRule::FixFailingCi));
    assert!(!mgr.is_pending(&pr, AutopilotRule::ReviewPr));

    let mut other = pr.clone();
    other.number += 1;
    assert!(!mgr.is_pending(&other, AutopilotRule::FixFailingCi));

    let mut elsewhere = pr.clone();
    elsewhere.repo_path = "/tmp/other".to_owned();
    assert!(!mgr.is_pending(&elsewhere, AutopilotRule::FixFailingCi));

    let mut issue = pr;
    issue.kind = WorkKind::Issue;
    assert!(!mgr.is_pending(&issue, AutopilotRule::FixFailingCi));
}

#[test]
fn queued_reviews_ask_for_the_signed_in_user_only_when_ci_fixes_are_on() {
    let mgr = AutopilotManager::new(None);
    mgr.enqueue_pending(
        sample_pr("alice", &[], false),
        plan(AutopilotRule::ReviewPr),
    );

    let host = ("/tmp/repo".to_owned(), "github.com".to_owned());
    assert_eq!(mgr.pending_authorship_hosts(false), []);
    assert_eq!(
        mgr.pending_authorship_hosts(true),
        std::slice::from_ref(&host)
    );

    // An issue's plan always does, as it is made for the user's own issues only.
    let mut issue = sample_issue("Plan me", &[]);
    issue.url = "https://github.com/org/repo/issues/7".to_owned();
    mgr.enqueue_pending(issue, plan(AutopilotRule::PlanIssue));
    assert_eq!(mgr.pending_authorship_hosts(false), [host]);
}

#[test]
fn a_wait_for_an_evaluation_is_a_deferral_that_ends_with_the_hold() {
    assert!(AutopilotOutcome::DeferredEvaluation.is_deferral());
    assert_eq!(EVALUATION_HOLD_SECS, 600, "ten minutes");
    assert!(!evaluation_hold_is_over(None, u64::MAX), "not waited yet");
    assert!(!evaluation_hold_is_over(Some(1_000), 1_000));
    assert!(!evaluation_hold_is_over(
        Some(1_000),
        1_000 + EVALUATION_HOLD_SECS - 1
    ));
    assert!(evaluation_hold_is_over(
        Some(1_000),
        1_000 + EVALUATION_HOLD_SECS
    ));
    assert!(
        !evaluation_hold_is_over(Some(1_000), 10),
        "a clock set back"
    );
}

#[test]
fn the_first_record_of_an_outcome_is_of_the_item_s_rule_and_revision() {
    let mgr = AutopilotManager::new(None);
    let issue = sample_issue("Fix the typo", &[]);
    let record = |item: &HubItem, rule, outcome| {
        mgr.record(
            item,
            AutopilotRecord {
                rule,
                outcome,
                detail: String::new(),
                pipeline_id: None,
            },
        );
    };

    let waits = AutopilotOutcome::DeferredEvaluation;
    let implement = AutopilotRule::ImplementEasyIssue;
    assert_eq!(mgr.first_recorded(&issue, implement, waits), None);

    record(&issue, implement, waits);

    let first = mgr
        .first_recorded(&issue, implement, waits)
        .expect("recorded");

    assert_eq!(
        mgr.first_recorded(&issue, AutopilotRule::PlanIssue, waits),
        None
    );
    assert_eq!(
        mgr.first_recorded(&issue, implement, AutopilotOutcome::DeferredQuota),
        None
    );

    let mut edited = issue.clone();
    edited.revision = format!("{}-new", issue.revision);
    assert_eq!(mgr.first_recorded(&edited, implement, waits), None);

    let mut other = issue.clone();
    other.number += 1;
    assert_eq!(mgr.first_recorded(&other, implement, waits), None);

    // Recorded again later, after another outcome: the first time stands.
    mgr.age_history(100);
    record(&issue, implement, AutopilotOutcome::DeferredQuota);
    record(&issue, implement, waits);
    assert_eq!(mgr.view(true, 0).entries.len(), 3);
    assert_eq!(
        mgr.first_recorded(&issue, implement, waits),
        Some(first - 100)
    );
}

#[test]
fn a_queued_review_of_a_draft_applies_only_to_one_postil_opened() {
    let settings = AutopilotSettings {
        enabled: true,
        auto_review_prs: true,
        ..Default::default()
    };

    let ready = sample_pr("alice", &[], false);
    let mut draft = ready.clone();
    draft.is_draft = true;

    let review = PendingAutopilot {
        item: ready,
        plan: plan(AutopilotRule::ReviewPr),
        queued_at: 0,
        since: 0,
    };
    assert!(!pending_still_applies(&review, &draft, &settings, false));
    assert!(pending_still_applies(&review, &draft, &settings, true));
}

#[test]
fn a_draft_s_review_waits_for_a_coming_fix_and_not_for_its_checks() {
    let on = AutopilotSettings {
        enabled: true,
        auto_review_prs: true,
        auto_fix_my_failing_ci: true,
        ..Default::default()
    };

    let mut draft = sample_pr("alice", &[], true);
    draft.checks_state = Some("pending".to_owned());

    let fresh = ReviewContext {
        now: 10_000,
        settling: true,
        ..ReviewContext::default()
    };
    assert_eq!(review_waits(&draft, &on, Some("alice"), fresh), None);

    let fix = ReviewContext {
        fix_coming: true,
        ..fresh
    };
    assert_eq!(
        review_waits(&draft, &on, Some("alice"), fix),
        Some(ReviewWaits::ForTheFix)
    );

    // Marked ready, the same pull request waits for the checks that starts.
    draft.is_draft = false;
    assert_eq!(
        review_waits(&draft, &on, Some("alice"), fresh),
        Some(ReviewWaits::ForItsChecks)
    );
}

#[test]
fn a_review_launched_at_a_commit_counts_at_any_revision_of_it_and_across_processes() {
    let dir = crate::testing::TempDir::new("autopilot-reviewed-head");
    let file = dir.path().join("autopilot.json");
    let (one, two) = (
        AutopilotManager::new(Some(file.clone())),
        AutopilotManager::new(Some(file)),
    );

    let draft = sample_pr("alice", &[], true);
    assert!(!two.has_reviewed_head(&draft));
    launched(&one, &draft, AutopilotOutcome::DeferredConcurrency);
    assert!(
        !two.has_reviewed_head(&draft),
        "a deferral reviewed nothing"
    );
    launched(&one, &draft, AutopilotOutcome::Launched);

    // Marked ready: a new revision of the same commit.
    let mut ready = sample_pr("alice", &[], false);
    ready.updated_at = "t2".to_owned();
    ready.revision = format!("t2:{}", ready.head_oid.as_deref().unwrap());
    assert_ne!(ready.revision, draft.revision);
    assert!(two.has_reviewed_head(&ready));
    assert!(!two.has_launched_revision(&ready, AutopilotRule::ReviewPr));

    // A new commit is reviewed again; so is another pull request, and a CI fix's launch is no
    // review.
    let mut pushed = ready.clone();
    pushed.head_oid = Some("sha2".to_owned());
    pushed.revision = "t3:sha2".to_owned();
    assert!(!two.has_reviewed_head(&pushed));

    let mut other = ready.clone();
    other.number += 1;
    assert!(!two.has_reviewed_head(&other));
    one.record(
        &pushed,
        AutopilotRecord {
            rule: AutopilotRule::FixFailingCi,
            outcome: AutopilotOutcome::Launched,
            detail: String::new(),
            pipeline_id: None,
        },
    );
    assert!(!two.has_reviewed_head(&pushed));

    // A head the revision only ends in part with is another commit.
    let mut prefix = ready.clone();
    prefix.head_oid = Some("ha1".to_owned());
    assert!(!two.has_reviewed_head(&prefix));

    let mut no_head = ready.clone();
    no_head.head_oid = None;
    assert!(!two.has_reviewed_head(&no_head));

    // The same number and commit in another repository, or an issue, is not this pull request.
    let mut elsewhere = draft.clone();
    elsewhere.repo_path = "/elsewhere".to_owned();

    let mut issue = draft.clone();
    issue.kind = WorkKind::Issue;

    let fresh = |name: &str| {
        let dir = crate::testing::TempDir::new(name);
        let manager = AutopilotManager::new(Some(dir.path().join("autopilot.json")));
        (dir, manager)
    };
    let (_dir, other_repo) = fresh("autopilot-reviewed-elsewhere");
    launched(&other_repo, &elsewhere, AutopilotOutcome::Launched);
    launched(&other_repo, &issue, AutopilotOutcome::Launched);
    assert!(!other_repo.has_reviewed_head(&ready));

    // The launch is kept past the history that lists it, in the state file.
    let (dir, kept) = fresh("autopilot-reviewed-kept");
    launched(&kept, &draft, AutopilotOutcome::Launched);
    drop(kept);
    std::fs::remove_file(dir.path().join("autopilot.json")).unwrap();

    let later = AutopilotManager::new(Some(dir.path().join("autopilot.json")));
    assert!(later.has_reviewed_head(&ready));
}

/// A token in a request's call is masked before the Activity feed keeps it or a notification
/// shows it (issue #331).
#[test]
fn a_token_in_a_request_s_call_is_masked() {
    use crate::run::{OpenRequest, RequestKind, RequestState, RunRequest};

    let with_token = RunRequest {
        run_id: "R2".to_owned(),
        request: OpenRequest {
            number: 0,
            kind: RequestKind::Permission,
            title: "git push https://x-access-token:ghs_abcdefghij0123456789@github.com/o/r HEAD"
                .to_owned(),
        },
        item: None,
        state: RequestState::Unasked,
    };
    let (_, said) = request_summary(&with_token).unwrap();
    assert_eq!(
        said,
        "An agent ran \u{201c}git push https://***@github.com/o/r HEAD\u{201d} without asking \
         Postil"
    );
}

#[test]
fn a_run_that_waits_for_the_engineer_is_urgent_and_said_in_words_of_its_request() {
    use crate::run::{OpenRequest, RequestKind, RequestState, RunRequest};
    use std::time::Duration;

    let asked = |kind, title: &str, state| RunRequest {
        run_id: "R2".to_owned(),
        request: OpenRequest {
            number: 0,
            kind,
            title: title.to_owned(),
        },
        item: Some((WorkKind::Issue, 7)),
        state,
    };
    let question = asked(
        RequestKind::Question,
        "Return 400\nor 422?",
        RequestState::Asked,
    );
    assert_eq!(
        request_summary(&question),
        Some((
            HubEventKind::AgentWaits,
            "An agent asks you: \u{201c}Return 400 or 422?\u{201d}".to_owned()
        ))
    );

    let permission = asked(
        RequestKind::Permission,
        &"é".repeat(100),
        RequestState::Asked,
    );
    let (_, said) = request_summary(&permission).unwrap();
    assert_eq!(
        said,
        format!(
            "An agent asks you to allow \u{201c}{}…\u{201d}",
            "é".repeat(80)
        )
    );

    let stopped = asked(
        RequestKind::Question,
        "Which one?",
        RequestState::Unanswered(Duration::from_mins(30)),
    );
    assert_eq!(
        request_summary(&stopped),
        Some((
            HubEventKind::AgentStopped,
            "Stopped: nobody answered \u{201c}Which one?\u{201d} within 30 min".to_owned()
        ))
    );

    // Closed, it is news of nothing.
    let closed = asked(RequestKind::Question, "Which one?", RequestState::Closed);
    assert_eq!(request_summary(&closed), None);

    // A call the agent ran without asking is said by the call (issue #316).
    let unasked = asked(
        RequestKind::Permission,
        "git push origin HEAD",
        RequestState::Unasked,
    );
    assert_eq!(
        request_summary(&unasked),
        Some((
            HubEventKind::AgentUnasked,
            "An agent ran \u{201c}git push origin HEAD\u{201d} without asking Postil".to_owned()
        ))
    );

    // A run of no Hub item is told by a notification of its own, at any level but Off.
    assert_eq!(
        request_notification(
            "postil",
            "R2",
            "An agent asks you",
            NotificationLevel::HighSignal
        ),
        Some((
            "Postil · postil".to_owned(),
            "An agent asks you (R2)".to_owned()
        ))
    );
    assert_eq!(
        request_notification("postil", "R2", "An agent asks you", NotificationLevel::Off),
        None
    );

    // Urgent: told at high signal, and at no level when notifications are off.
    let pr = sample_pr("bob", &[], false);
    for kind in [
        HubEventKind::AgentWaits,
        HubEventKind::AgentStopped,
        HubEventKind::AgentUnasked,
    ] {
        let event = sample_event(&pr, kind);
        let one = std::slice::from_ref(&event);
        assert!(notification_for(one, NotificationLevel::HighSignal).is_some());
        assert_eq!(notification_for(one, NotificationLevel::Off), None);
    }
}

/// A blocker of `item` (#296): issue `reference` its body names.
fn blocked(mut item: HubItem, reference: &str) -> HubItem {
    item.blocked_by.push(crate::hub::IssueBlocker {
        source: crate::hub::BlockerSource::Reference,
        reference: reference.to_owned(),
        url: None,
        unknown: false,
    });
    item
}

#[test]
fn a_blocked_issue_is_left_until_it_is_ready() {
    let settings = AutopilotSettings {
        enabled: true,
        auto_plan_high_priority_issues: true,
        auto_implement_label: Some("postil:auto".to_owned()),
        ..Default::default()
    };
    let evaluate = |item: &HubItem| {
        evaluate_event(
            &sample_event(item, HubEventKind::IssueOpened),
            item,
            &settings,
            Some("alice"),
            false,
        )
    };

    let easy = sample_issue("Fix typo in tooltip", &["typo", "postil:auto"]);
    let held = blocked(easy.clone(), "api#4");
    let Some(RuleMatch::Skip {
        rule,
        outcome,
        detail,
    }) = evaluate(&held)
    else {
        panic!("a blocked issue is skipped");
    };
    assert_eq!(rule, AutopilotRule::ImplementEasyIssue);
    assert_eq!(outcome, AutopilotOutcome::SkippedBlocked);
    assert_eq!(
        detail,
        "Issue #7 is blocked by api#4: left until it is ready"
    );
    assert!(matches!(evaluate(&easy), Some(RuleMatch::Launch(_))));

    let critical = sample_issue("Crash on empty workspace", &["bug", "critical"]);
    let mut labelled = critical.clone();
    labelled.labels.push("blocked".to_owned());
    labelled.blocked_by.push(crate::hub::IssueBlocker {
        source: crate::hub::BlockerSource::Label,
        reference: "blocked".to_owned(),
        url: None,
        unknown: false,
    });
    assert!(matches!(
        evaluate(&labelled),
        Some(RuleMatch::Skip {
            rule: AutopilotRule::PlanIssue,
            outcome: AutopilotOutcome::SkippedBlocked,
            ref detail,
        }) if detail.contains("its `blocked` label")
    ));

    // One no rule takes up says nothing.
    let plain = blocked(sample_issue("Rename a field", &[]), "#3");
    assert!(evaluate(&plain).is_none());

    // A plan queued before its issue was found blocked is dropped.
    let applies = |pending: &PendingAutopilot, now: &HubItem| {
        pending_still_applies(pending, now, &settings, false)
    };

    let implement = PendingAutopilot {
        item: easy.clone(),
        plan: plan(AutopilotRule::ImplementEasyIssue),
        queued_at: 0,
        since: 0,
    };
    assert!(applies(&implement, &easy));
    assert!(!applies(&implement, &held));

    let plan_it = PendingAutopilot {
        item: critical.clone(),
        plan: plan(AutopilotRule::PlanIssue),
        queued_at: 0,
        since: 0,
    };
    assert!(applies(&plan_it, &critical));
    assert!(!applies(&plan_it, &blocked(critical.clone(), "#3")));
}

/// A retry of the queue reads its plans in place, and takes out only one that was not queued
/// again meanwhile; one queued again keeps the time it began to wait, and a plan of a file
/// from before that, whose version retries may have moved past the clock, is never said to
/// wait since a time to come (issue #346).
#[test]
fn a_retry_takes_out_of_the_queue_only_what_was_not_queued_again() {
    let mgr = AutopilotManager::new(None);
    let pr = sample_pr("alice", &[], false);
    mgr.enqueue_pending(pr.clone(), plan(AutopilotRule::ReviewPr));

    let mut other = pr.clone();
    other.number = 8;
    mgr.enqueue_pending(other.clone(), plan(AutopilotRule::ReviewPr));

    let read = mgr.pending_entries();
    assert_eq!(read.len(), 2);
    assert_eq!(mgr.pending_len(), 2, "read, not taken");

    let since = mgr.view(true, 0).pending[0].queued_at;

    // The first waits on: queued again, its time kept, it stays.
    mgr.enqueue_pending(pr.clone(), plan(AutopilotRule::ReviewPr));
    assert!(!mgr.settle_pending(&read[0]));

    // The second launched: taken out, and not put back by a stale copy.
    assert!(mgr.settle_pending(&read[1]));
    assert!(!mgr.settle_pending(&read[1]));

    let view = mgr.view(true, 0);
    assert_eq!(view.pending_count, 1);
    assert_eq!(view.pending[0].number, pr.number);
    assert_eq!(view.pending[0].queued_at, since);

    let now = crate::usage::now_secs();
    let legacy = PendingAutopilot {
        item: other,
        plan: plan(AutopilotRule::ReviewPr),
        queued_at: now + 4_500,
        since: 0,
    };
    assert!(PendingLaunchView::of(&legacy).queued_at <= crate::usage::now_secs());
}

/// What the engineer is told of a pipeline that stopped for them.
#[test]
fn a_pipeline_that_stopped_for_the_engineer_is_told_of_in_its_own_words() {
    use crate::hub::HubEventKind::{AgentStopped, AgentWaits};
    use crate::run::{OpenRequest, RequestKind, RequestState, RunRequest};

    for (state, title, kind, says) in [
        (
            RequestState::Failed,
            "Review: stopped: its agent did nothing for 30 min. Retry runs it again",
            AgentStopped,
            "A pipeline failed at Review: stopped: its agent did nothing for 30 min. Retry runs \
             it again",
        ),
        (
            RequestState::Gate,
            "Split the lock",
            AgentWaits,
            "A plan waits for your approval",
        ),
        (
            RequestState::Decision,
            "One lock or two?",
            AgentWaits,
            "A pipeline needs your decision: \u{201c}One lock or two?\u{201d}",
        ),
    ] {
        let request = RunRequest {
            run_id: "R2".to_owned(),
            request: OpenRequest {
                number: 1,
                kind: RequestKind::Question,
                title: title.to_owned(),
            },
            item: None,
            state,
        };
        let told = super::notify::request_summary(&request);
        assert_eq!(told, Some((kind, says.to_owned())));
    }
}

/// An issue is of those it is assigned to, whoever opened it; a pull request stays its author's,
/// as its assignees may as well be who reviews it.
#[test]
fn an_issue_is_of_those_it_is_assigned_to_and_of_its_author_without_one() {
    let whose_by = |author: &str, kind: WorkKind, assignees: &[&str]| {
        let mut item = crate::hub::events::tests::make_pr(1, "a");
        item.kind = kind;
        item.author = author.to_owned();
        item.assignees = assignees.iter().map(|&login| login.to_owned()).collect();

        authorship(&item, Some("ann"))
    };
    let whose = |kind: WorkKind, assignees: &[&str]| whose_by("Ann", kind, assignees);

    assert_eq!(whose(WorkKind::Issue, &[]), Authorship::Mine);
    assert_eq!(whose(WorkKind::Issue, &["bob", "ann"]), Authorship::Mine);
    assert_eq!(whose(WorkKind::Issue, &["bob"]), Authorship::Theirs);
    assert_eq!(whose(WorkKind::PullRequest, &["bob"]), Authorship::Mine);

    let by_bob = |kind: WorkKind, assignees: &[&str]| whose_by("bob", kind, assignees);
    assert_eq!(by_bob(WorkKind::Issue, &[]), Authorship::Theirs);
    assert_eq!(by_bob(WorkKind::Issue, &["bob"]), Authorship::Theirs);
    assert_eq!(by_bob(WorkKind::Issue, &["bob", "Ann"]), Authorship::Mine);
    assert_eq!(by_bob(WorkKind::PullRequest, &["ann"]), Authorship::Theirs);
}
