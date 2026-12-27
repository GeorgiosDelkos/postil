//! Tests of the monitored list two windows share, of when a repository is due, and of what a
//! sync keeps, with no `gh` to ask (`sync_tests` has those).

use super::*;
use crate::github::{GhIssue, GhPr};

pub(super) fn sample_issue(number: u64, title: &str, labels: &[&str]) -> GhIssue {
    GhIssue {
        number,
        title: title.to_owned(),
        body: String::new(),
        url: format!("https://github.com/org/repo/issues/{number}"),
        labels: labels.iter().map(|s| (*s).to_owned()).collect(),
        assignees: Vec::new(),
        author: "alice".to_owned(),
        created_at: "2026-11-28T10:00:00Z".to_owned(),
        updated_at: "2026-11-28T11:00:00Z".to_owned(),
    }
}

pub(super) fn test_manager() -> HubManager {
    let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
    HubManager::new(
        None,
        scanner(),
        crate::memory::Memory::new(scanner()),
        Arc::new(|| {}),
    )
}

#[test]
fn two_processes_changing_the_monitored_list_keep_each_other_s_changes() {
    let dir = crate::testing::TempDir::new("hub-two-writers");
    let file = dir.path().join("hub.json");
    let manager = || {
        let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
        HubManager::new(
            Some(file.clone()),
            scanner(),
            crate::memory::Memory::new(scanner()),
            Arc::new(|| {}),
        )
    };

    let listed = |path: &str| MonitoredRepo {
        path: path.to_owned(),
        selected: true,
        added_at: 1,
    };
    save_json_relaxed(
        &file,
        &HubFile {
            version: HUB_VERSION,
            repos: vec![listed("/a"), listed("/b")],
        },
    )
    .unwrap();

    let (one, two) = (manager(), manager());
    let root = dir.path().join("repo");
    std::fs::create_dir(&root).unwrap();

    let added = Repo::init(&root)
        .unwrap()
        .root()
        .to_string_lossy()
        .into_owned();

    let paths = |hub: &HubManager| -> Vec<(String, bool)> {
        lock(&hub.inner)
            .repos
            .iter()
            .map(|r| (r.path.clone(), r.selected))
            .collect()
    };

    // A start goes on from the highest event id kept, so none repeats a stored one.
    let mut seq = 41;
    let mut store = EventStore::default();
    store.push_many(events::tests::diff_items(
        &[],
        &[evaluate_issue(
            "/b",
            "o/b",
            sample_issue(1, "t", &[]),
            vec![],
            &[],
        )],
        1,
        &mut seq,
    ));
    store.save(&dir.path().join("hub-events.json"));
    assert_eq!(lock(&manager().inner).event_seq, 42);

    one.add_repo(&root, false).unwrap();
    lock(&one.inner)
        .by_path
        .insert("/a".to_owned(), RepoSyncState::default());

    // The second removes one: the first's addition stays.
    two.remove_repo("/a");
    assert_eq!(
        paths(&two),
        [("/b".to_owned(), true), (added.clone(), true)]
    );

    // The first changes them all: the second's removal stays.
    one.set_all_selected(false);

    let expected = [("/b".to_owned(), false), (added.clone(), false)];
    assert_eq!(paths(&one), expected);
    assert!(
        !lock(&one.inner).by_path.contains_key("/a"),
        "what was kept for the removed one goes with it"
    );
    assert_eq!(paths(&manager()), expected, "as saved");

    // One repository at a time too, and a file that is gone is no change.
    two.set_selected(&added, true);
    assert_eq!(paths(&manager())[1], (added.clone(), true));

    // A file that cannot be read is no change, as one gone is: nothing is dropped.
    std::fs::write(&file, "{ not json").unwrap();
    two.set_selected("/b", false);
    assert_eq!(paths(&two).len(), 2, "{:?}", paths(&two));
    std::fs::remove_file(&file).unwrap();
    one.set_selected("/b", true);
    assert_eq!(
        paths(&manager()),
        [("/b".to_owned(), true), (added, false)],
        "the first's list as it knew it, with its change"
    );
}

/// A window that changes nothing sees the other's changes to the list as it syncs or shows
/// the Hub: one added shows with its cached items, and one removed goes with its events.
#[test]
fn a_window_follows_the_other_s_changes_to_the_list() {
    let dir = crate::testing::TempDir::new("hub-follow-file");
    let file = dir.path().join("hub.json");
    let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // The second window's: the first's own syncs tell its page, not this one's.
    let manager = |told: Arc<std::sync::atomic::AtomicUsize>| {
        let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
        HubManager::new(
            Some(file.clone()),
            scanner(),
            crate::memory::Memory::new(scanner()),
            Arc::new(move || {
                told.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        )
    };

    let told_count = || told.load(std::sync::atomic::Ordering::SeqCst);

    save_json_relaxed(
        &file,
        &HubFile {
            version: HUB_VERSION,
            repos: vec![MonitoredRepo {
                path: "/b".to_owned(),
                selected: true,
                added_at: 1,
            }],
        },
    )
    .unwrap();

    let root = dir.path().join("repo");
    std::fs::create_dir(&root).unwrap();

    let repo = Repo::init(&root).unwrap();
    let added = repo.root().to_string_lossy().into_owned();
    let cached = evaluate_issue(&added, "o/r", sample_issue(5, "t", &[]), vec![], &[]);
    save_repo_cache(
        &repo,
        7,
        std::slice::from_ref(&cached),
        SyncMarks::default(),
    );

    let (one, two) = (manager(Arc::default()), manager(Arc::clone(&told)));
    let mut seq = 0;
    let from_b = events::tests::diff_items(
        &[],
        &[evaluate_issue(
            "/b",
            "o/b",
            sample_issue(1, "t", &[]),
            vec![],
            &[],
        )],
        1,
        &mut seq,
    );
    {
        let mut inner = lock(&two.inner);
        inner.events.push_many(from_b);
        inner.events.save(&dir.path().join("hub-events.json"));
    }

    one.add_repo(&root, false).unwrap();

    let before = told_count();
    let view = two.view();

    assert_eq!(told_count(), before + 1, "the page is told of the change");
    two.view();
    assert_eq!(told_count(), before + 1, "and only of a change");
    assert_eq!(view.repos.len(), 2);
    assert_eq!(view.items.len(), 1, "its cached items show at once");

    let trusted = |hub: &HubManager| {
        let inner = lock(&hub.inner);
        let state = &inner.by_path[&added];
        (state.has_synced_once, state.last_synced, state.items.len())
    };
    // Its cache is from before it was added (an old one, of a repository added again):
    // shown, but its first sync here raises no events for all since.
    assert_eq!(trusted(&two), (false, Some(7), 1));

    one.remove_repo("/b");

    let view = two.view();
    assert_eq!(view.repos.len(), 1);
    assert!(view.events.is_empty(), "{:?}", view.events);
    assert!(
        EventStore::load(&dir.path().join("hub-events.json"))
            .all()
            .is_empty(),
        "nor saved back"
    );
}

/// A repository the other window unselected is not watched here either: selected again
/// there, its first sync here raises no events for what changed in between.
#[test]
fn a_repository_the_other_window_unselected_is_not_watched_here() {
    let dir = crate::testing::TempDir::new("hub-unselected-elsewhere");
    let file = dir.path().join("hub.json");
    let manager = || {
        let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
        HubManager::new(
            Some(file.clone()),
            scanner(),
            crate::memory::Memory::new(scanner()),
            Arc::new(|| {}),
        )
    };

    save_json_relaxed(
        &file,
        &HubFile {
            version: HUB_VERSION,
            repos: vec![MonitoredRepo {
                path: "/b".to_owned(),
                selected: true,
                added_at: 1,
            }],
        },
    )
    .unwrap();

    let (one, two) = (manager(), manager());
    one.seed_snapshot("/b", Vec::new());
    let unwatched = || lock(&one.inner).by_path["/b"].unwatched;
    assert!(!unwatched());

    two.set_selected("/b", false);
    assert!(!one.view().repos[0].selected);
    assert!(unwatched(), "unselected there, not watched here");
    two.set_selected("/b", true);
    assert!(one.view().repos[0].selected);
    assert!(unwatched(), "until a sync brings its snapshot up to date");
}

/// A newer Postil's `hub.json` is neither read nor written, and the Hub says so; a save
/// whose lock waited too long keeps no stamp, so the next change reads the file again.
#[test]
fn a_newer_postil_s_list_is_left_alone_and_an_unlocked_save_is_read_again() {
    let dir = crate::testing::TempDir::new("hub-newer-list");
    let file = dir.path().join("hub.json");
    let manager = || {
        let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
        HubManager::new(
            Some(file.clone()),
            scanner(),
            crate::memory::Memory::new(scanner()),
            Arc::new(|| {}),
        )
    };

    save_json_relaxed(
        &file,
        &HubFile {
            version: HUB_VERSION,
            repos: vec![MonitoredRepo {
                path: "/b".to_owned(),
                selected: true,
                added_at: 1,
            }],
        },
    )
    .unwrap();

    let two = manager();
    assert!(!two.view().list_not_saved);

    let added = "/b".to_owned();

    std::fs::write(
        &file,
        format!(r#"{{"version":{},"repos":[]}}"#, HUB_VERSION + 1),
    )
    .unwrap();

    let newer = std::fs::read(&file).unwrap();

    assert!(two.view().list_not_saved);
    two.set_selected(&added, false);
    assert_eq!(std::fs::read(&file).unwrap(), newer);

    // A save without the file's lock keeps no stamp, so the next change reads it again.
    let third = manager();
    let mut inner = lock(&third.inner);
    inner.newer_file = false;
    third.save_locked(&mut inner, None);
    assert_eq!(inner.seen, None);
}

/// A repository the other window added is shown with its cache; the cache is trusted (its
/// first sync here raises the events since) only when taken since it was listed. A sync that
/// started from nothing is given it; state a sync already set, any of it, is left alone.
#[test]
fn hydrate_trusts_only_a_cache_taken_since_the_repository_was_listed() {
    let dir = crate::testing::TempDir::new("hub-hydrate");
    let repo = Repo::init(dir.path()).unwrap();
    let path = repo.root().to_string_lossy().into_owned();
    let hub = test_manager();
    lock(&hub.inner).repos.push(MonitoredRepo {
        path: path.clone(),
        selected: true,
        added_at: 100,
    });

    let cached = evaluate_issue(&path, "o/r", sample_issue(5, "t", &[]), vec![], &[]);
    let state = |items: Vec<HubItem>, last_synced, has_synced_once| RepoSyncState {
        items,
        last_synced,
        has_synced_once,
        ..RepoSyncState::default()
    };

    let hydrated = |ts: u64, before: Option<RepoSyncState>| {
        save_repo_cache(
            &repo,
            ts,
            std::slice::from_ref(&cached),
            SyncMarks::default(),
        );

        let mut inner = lock(&hub.inner);
        inner.by_path.remove(&path);
        if let Some(before) = before {
            inner.by_path.insert(path.clone(), before);
        }

        drop(inner);
        hub.hydrate(vec![path.clone(), "/not-listed".to_owned()]);
        let inner = lock(&hub.inner);
        assert!(!inner.repo_cache.contains_key("/not-listed"));

        let s = &inner.by_path[&path];

        (s.has_synced_once, s.last_synced, s.items.len())
    };
    assert_eq!(hydrated(50, None), (false, Some(50), 1), "from before");
    assert_eq!(hydrated(150, None), (true, Some(150), 1), "since");

    let started = Some(RepoSyncState::default());
    assert_eq!(
        hydrated(150, started),
        (true, Some(150), 1),
        "a sync under way"
    );

    let mut other = cached.clone();
    other.number = 6;
    for (before, after) in [
        (state(Vec::new(), None, true), (true, None, 0)),
        (state(Vec::new(), Some(1), false), (false, Some(1), 0)),
        (state(vec![other], None, false), (false, None, 1)),
    ] {
        assert_eq!(hydrated(150, Some(before)), after);
    }
}

#[test]
fn the_view_counts_every_repository_s_items_and_lists_the_selected_ones() {
    let hub = test_manager();
    let issue = |path: &str, number: u64| {
        evaluate_issue(path, "o/r", sample_issue(number, "t", &[]), vec![], &[])
    };
    let mut pr = issue("/a", 2);
    pr.kind = WorkKind::PullRequest;

    let mut urgent = issue("/a", 1);
    urgent.priority_score = pr.priority_score.saturating_add(10);
    hub.seed_snapshot("/a", vec![pr, urgent]);
    hub.seed_snapshot("/b", vec![issue("/b", 3)]);
    hub.set_selected("/b", false);
    assert!(!hub.view().syncing);

    // A sync under way anywhere, an unselected repository's too, shows.
    lock(&hub.inner).by_path.get_mut("/b").unwrap().syncing = true;

    let view = hub.view();
    assert!(view.syncing);

    let counts: Vec<(&str, usize, usize, bool)> = view
        .repos
        .iter()
        .map(|r| (r.path.as_str(), r.open_issues, r.open_prs, r.selected))
        .collect();
    assert_eq!(counts, [("/a", 1, 1, true), ("/b", 1, 0, false)]);

    let shown: Vec<u64> = view.items.iter().map(|i| i.number).collect();
    assert_eq!(
        shown,
        [1, 2],
        "only the selected repository's, the highest priority first"
    );
}

fn synced_state(last_synced: u64) -> RepoSyncState {
    RepoSyncState {
        last_synced: Some(last_synced),
        has_synced_once: true,
        ..RepoSyncState::default()
    }
}

#[test]
fn an_issue_created_here_stays_until_a_fetch_lists_it_or_its_grace_passes() {
    let item = |number| evaluate_issue("/r", "o/r", sample_issue(number, "t", &[]), vec![], &[]);
    let numbers = |items: &[HubItem]| items.iter().map(|i| i.number).collect::<Vec<_>>();
    let mut pending = vec![(item(7), 1_000), (item(8), 1_000), (item(9), 500)];
    // A fetch that lags behind: #7 and #8 are added and kept; #9 is past its grace. A
    // pull request numbered 7 is not the issue.
    let mut pull = item(7);
    pull.kind = WorkKind::PullRequest;
    let mut items = vec![item(1), pull];
    merge_created(&mut pending, &mut items, 1_000 + CREATED_GRACE_SECS - 1);
    assert_eq!(numbers(&items), [1, 7, 7, 8]);
    assert_eq!(
        numbers(&pending.iter().map(|(i, _)| i.clone()).collect::<Vec<_>>()),
        [7, 8]
    );

    // A fetch that lists #7 takes over from it; #8, past its grace now, is taken as gone.
    let mut fresh = item(7);
    fresh.title = "as fetched".to_owned();
    let mut items = vec![item(1), fresh];
    merge_created(&mut pending, &mut items, 1_000 + CREATED_GRACE_SECS);
    assert_eq!(numbers(&items), [1, 7]);
    assert_eq!(items[1].title, "as fetched");
    assert_eq!(pending, []);

    // Created at a time ahead of now: the clock was set back, and the grace is over.
    let mut pending = vec![(item(10), 2_000), (item(11), 1_000)];
    let mut items = vec![item(1)];
    merge_created(&mut pending, &mut items, 1_000);
    assert_eq!(numbers(&items), [1, 11]);
    assert_eq!(pending.len(), 1);
}

#[test]
fn a_repo_is_due_after_the_interval_and_never_while_in_flight() {
    let state = synced_state(1_000);
    assert!(!state.is_due(1_059, 60));
    assert!(state.is_due(1_060, 60));
    assert!(RepoSyncState::default().is_due(5, 60), "never synced");

    let syncing = RepoSyncState {
        syncing: true,
        ..RepoSyncState::default()
    };
    assert!(!syncing.is_due(10_000, 60));
}

#[test]
fn a_repo_synced_this_second_is_not_due_and_a_retry_due_now_holds_no_more() {
    assert!(!synced_state(1_000).is_due(1_000, 60));

    let retry_now = RepoSyncState {
        next_retry_at: 1_000,
        ..synced_state(0)
    };
    assert!(!retry_now.in_backoff(1_000));
    assert!(retry_now.is_due(1_000, 60));

    let retry_soon = RepoSyncState {
        next_retry_at: 1_001,
        ..synced_state(0)
    };
    assert!(retry_soon.in_backoff(1_000));
    assert!(!retry_soon.is_due(1_000, 60));
}

#[test]
fn the_scheduler_sleeps_until_the_soonest_repository_is_due() {
    let dir = crate::testing::TempDir::new("hub-next-due");
    let manager = test_manager();
    let now = now_secs();
    let mut paths = Vec::new();
    for name in ["syncing", "backoff", "due", "fresh"] {
        let path = dir.path().join(name);
        std::fs::create_dir(&path).unwrap();
        paths.push(path.to_string_lossy().into_owned());
    }

    let wait = |states: Vec<(usize, RepoSyncState)>| {
        {
            let mut inner = lock(&manager.inner);
            inner.repos = states
                .iter()
                .map(|(index, _)| MonitoredRepo {
                    path: paths[*index].clone(),
                    selected: true,
                    added_at: 0,
                })
                .collect();
            inner.by_path = states
                .into_iter()
                .map(|(index, state)| (paths[index].clone(), state))
                .collect();
        }
        manager.next_due_wait(600).as_secs()
    };

    assert_eq!(wait(Vec::new()), 600, "nothing selected: one interval");

    // Synced 100 s ago: due in 500 s, or 499 should a second have passed since `now`.
    let fresh = wait(vec![(3, synced_state(now - 100))]);
    assert!((499..=500).contains(&fresh), "{fresh}");

    // Backing off for 120 s more: woken then, not after the interval.
    let backoff = || RepoSyncState {
        next_retry_at: now + 120,
        ..synced_state(now - 10)
    };
    let backing_off = wait(vec![(1, backoff()), (3, synced_state(now - 100))]);
    assert!((119..=120).contains(&backing_off), "{backing_off}");

    // One already due: at once, which is one second.
    assert_eq!(wait(vec![(2, synced_state(now - 900)), (1, backoff())]), 1);

    // One syncing: looked at again within 5 s.
    let syncing = RepoSyncState {
        syncing: true,
        ..synced_state(now - 10)
    };
    assert_eq!(wait(vec![(0, syncing), (3, synced_state(now - 100))]), 5);
}

#[test]
fn a_clock_that_went_back_makes_a_repo_due_rather_than_stalling_it() {
    // Synced "in the future": the wall clock moved back an hour since.
    assert!(synced_state(10_000).is_due(6_400, 60));

    // A backoff further ahead than the longest one is over, for the same reason.
    let backed_off = RepoSyncState {
        next_retry_at: 6_400 + MAX_BACKOFF_SECS + 1,
        ..synced_state(0)
    };
    assert!(!backed_off.in_backoff(6_400));
    assert!(backed_off.is_due(6_400, 60));

    let in_backoff = RepoSyncState {
        next_retry_at: 6_500,
        ..synced_state(0)
    };
    assert!(in_backoff.in_backoff(6_400));
    assert!(!in_backoff.is_due(6_400, 60));
}

#[test]
fn next_due_wait_treats_a_future_sync_time_as_due() {
    let repo = crate::testing::TempDir::new("hub-next-due-skew");
    let manager = test_manager();
    let path = repo.path().to_string_lossy().into_owned();
    {
        let mut inner = lock(&manager.inner);
        inner.repos.push(MonitoredRepo {
            path: path.clone(),
            selected: true,
            added_at: 0,
        });
        inner.by_path.insert(path, synced_state(now_secs() + 3_600));
    }
    assert_eq!(manager.next_due_wait(600), Duration::from_secs(1));
}

#[test]
fn the_etag_shortcut_needs_a_recent_full_fetch_and_no_pull_request_waiting_on_github() {
    let now = 100_000;
    let mut state = synced_state(now);
    assert!(
        !state.etag_shortcut_allowed(now, FULL_REFRESH_SECS),
        "no full fetch in this process"
    );
    state.last_full_fetch = Some(now - FULL_REFRESH_SECS);
    assert!(
        !state.etag_shortcut_allowed(now, FULL_REFRESH_SECS),
        "the full fetch is too old"
    );
    state.last_full_fetch = Some(now - 10);
    assert!(state.etag_shortcut_allowed(now, FULL_REFRESH_SECS));

    let pr = |checks: &str, mergeable: &str| {
        let mut item = evaluate_pr(
            "/tmp/r",
            "postil",
            GhPr {
                number: 1,
                title: "t".to_owned(),
                body: String::new(),
                url: "https://github.com/org/repo/pull/1".to_owned(),
                labels: Vec::new(),
                assignees: Vec::new(),
                author: String::new(),
                head_ref: String::new(),
                head_oid: String::new(),
                base_ref: String::new(),
                is_draft: false,
                is_cross_repository: false,
                mergeable: mergeable.to_owned(),
                merge_state: String::new(),
                auto_merge: false,
                review_decision: String::new(),
                checks_state: checks.to_owned(),
                checks: Vec::new(),
                additions: 0,
                deletions: 0,
                changed_files: 0,
                created_at: String::new(),
                updated_at: String::new(),
            },
            Vec::new(),
            &[],
        );
        item.kind = WorkKind::PullRequest;
        item
    };
    state.items = vec![pr("passing", "MERGEABLE")];
    assert!(state.etag_shortcut_allowed(now, FULL_REFRESH_SECS));

    // A CI result or a computed mergeability never shows in the events feed.
    state.items = vec![pr("pending", "MERGEABLE")];
    assert!(!state.etag_shortcut_allowed(now, FULL_REFRESH_SECS));
    state.items = vec![pr("passing", "UNKNOWN")];
    assert!(!state.etag_shortcut_allowed(now, FULL_REFRESH_SECS));

    // Pending on a pull request untouched for an hour: a run stuck in a queue, left to the
    // next full fetch. Touched within it, or at a time ahead of now, it still holds it off.
    let mut stuck = pr("pending", "MERGEABLE");
    for (updated, allowed) in [
        ("1970-01-02T02:46:40Z", true),
        ("1970-01-02T02:46:41Z", false),
        ("1970-01-02T04:00:00Z", false),
    ] {
        stuck.updated_at = updated.to_owned();
        state.items = vec![stuck.clone()];
        assert_eq!(
            state.etag_shortcut_allowed(now, FULL_REFRESH_SECS),
            allowed,
            "{updated}"
        );
    }

    // Checks that wait only on a deployment's approval may wait for days: left to the next
    // full fetch, as a draft is. One still running beside them is not.
    let check = |status: &str| github::GhCheck {
        name: status.to_owned(),
        status: status.to_owned(),
        conclusion: String::new(),
        details_url: String::new(),
        workflow_name: String::new(),
    };

    let mut waiting = pr("pending", "MERGEABLE");
    waiting.checks = vec![check("COMPLETED"), check("SUCCESS"), check("WAITING")];
    state.items = vec![waiting.clone()];
    assert!(state.etag_shortcut_allowed(now, FULL_REFRESH_SECS));
    for running in ["IN_PROGRESS", "PENDING", "QUEUED"] {
        waiting.checks.push(check(running));
        state.items = vec![waiting.clone()];
        assert!(
            !state.etag_shortcut_allowed(now, FULL_REFRESH_SECS),
            "{running}"
        );
        waiting.checks.pop();
    }

    waiting.checks = vec![check("COMPLETED")];
    state.items = vec![waiting];
    assert!(
        !state.etag_shortcut_allowed(now, FULL_REFRESH_SECS),
        "pending, with nothing waiting"
    );
}

#[test]
fn a_wake_asked_for_while_the_scheduler_is_busy_is_kept() {
    let manager = test_manager();
    assert!(!*lock(&manager.scheduler.wake_lock));
    manager.wake_scheduler();
    assert!(
        *lock(&manager.scheduler.wake_lock),
        "the scheduler sees the wake on its next wait"
    );
}

#[test]
fn a_pull_request_s_settled_checks_are_kept_while_they_run_again() {
    let pr = |number, head: &str, checks: &str| {
        let pr = GhPr {
            number,
            title: "Fix".to_owned(),
            body: String::new(),
            url: String::new(),
            labels: Vec::new(),
            assignees: Vec::new(),
            author: "bob".to_owned(),
            head_ref: "fix".to_owned(),
            head_oid: head.to_owned(),
            base_ref: "main".to_owned(),
            is_draft: false,
            is_cross_repository: false,
            mergeable: String::new(),
            merge_state: String::new(),
            auto_merge: false,
            review_decision: String::new(),
            checks_state: checks.to_owned(),
            checks: Vec::new(),
            additions: 1,
            deletions: 1,
            changed_files: 1,
            created_at: String::new(),
            updated_at: String::new(),
        };
        evaluate_pr("/r", "o/r", pr, Vec::new(), &[])
    };
    let failed = pr(1, "a", "failing");
    let settled = SettledChecks {
        state: "failing".to_owned(),
        head_oid: Some("a".to_owned()),
    };
    assert_eq!(failed.settled_checks.as_ref(), Some(&settled));

    // What `gh` leaves empty is none; what it names is kept.
    assert_eq!(
        (failed.head_ref.as_deref(), failed.base_ref.as_deref()),
        (Some("fix"), Some("main"))
    );
    assert_eq!((&failed.mergeable, &failed.review_decision), (&None, &None));

    let issue = evaluate_issue("/r", "o/r", sample_issue(1, "t", &[]), vec![], &[]);

    // Running again at a new head: kept. Passing: its own. Another number's: not given.
    let mut items = vec![pr(1, "b", "pending"), pr(2, "c", "passing"), pr(3, "d", "")];
    carry_sync_state(&[failed, issue], &mut items, false);
    assert_eq!(items[0].settled_checks.as_ref(), Some(&settled));
    assert_eq!(items[1].settled_checks.as_ref().unwrap().state, "passing");
    assert_eq!(items[2].settled_checks, None);
}

#[test]
fn collect_recall_jobs_caps_cold_sync_to_highest_priority_items() {
    let mut items: Vec<HubItem> = (1..=20)
        .map(|n| {
            let mut item = evaluate_issue(
                "/tmp/r",
                "postil",
                sample_issue(n, &format!("Issue {n}"), &[]),
                Vec::new(),
                &[],
            );
            item.priority_score = u8::try_from(n * 4).unwrap();
            item
        })
        .collect();
    // Give item #1 the highest score to verify sorting by priority_score, not number.
    items[0].priority_score = 99;
    let jobs = collect_recall_jobs(&items, &HashMap::new(), true, 5);
    assert_eq!(jobs.len(), 5);

    let nums: Vec<u64> = jobs.iter().map(|((_, n), _)| *n).collect();
    assert_eq!(nums, vec![1, 20, 19, 18, 17]);
}

#[test]
fn prune_closed_strips_recently_closed_issues_until_fetch_omits_them_or_grace_expires() {
    let make = |n| {
        evaluate_issue(
            "/tmp/r",
            "postil",
            sample_issue(n, "T", &[]),
            Vec::new(),
            &[],
        )
    };

    let mut pending = vec![(WorkKind::Issue, 42, 1_000), (WorkKind::Issue, 43, 1_000)];
    let mut stale_fetch = vec![make(42), make(44)];
    prune_closed(&mut pending, &mut stale_fetch, 1_010);

    // #42 was stripped from stale fetch and remains pending; #43 was already absent so cleared.
    assert_eq!(
        stale_fetch.iter().map(|i| i.number).collect::<Vec<_>>(),
        vec![44]
    );
    assert_eq!(pending, vec![(WorkKind::Issue, 42, 1_000)]);

    // Once the grace window expires, #42 is no longer stripped (e.g. reopened on GitHub).
    let mut later_fetch = vec![make(42)];
    prune_closed(&mut pending, &mut later_fetch, 1_000 + CREATED_GRACE_SECS);
    assert_eq!(
        later_fetch.iter().map(|i| i.number).collect::<Vec<_>>(),
        vec![42]
    );
    assert_eq!(pending, Vec::<(WorkKind, u64, u64)>::new());
}

#[test]
fn prune_merged_pr_removes_pr_and_closing_issues_and_populates_pending_closed() {
    let dir = crate::testing::TempDir::new("hub-prune-merged");
    let repo_key = dir.path().to_string_lossy().into_owned();
    let mgr = test_manager();
    let issue_42 = evaluate_issue(
        &repo_key,
        "o/r",
        sample_issue(42, "Fix bug", &[]),
        Vec::new(),
        &[],
    );

    let issue_99 = evaluate_issue(
        &repo_key,
        "o/r",
        sample_issue(99, "Other issue", &[]),
        Vec::new(),
        &[],
    );

    let pr_90 = evaluate_pr(
        &repo_key,
        "o/r",
        GhPr {
            number: 90,
            title: "Fix #42".to_owned(),
            body: "Closes #42".to_owned(),
            url: "https://github.com/o/r/pull/90".to_owned(),
            labels: Vec::new(),
            assignees: Vec::new(),
            author: "alice".to_owned(),
            head_ref: "postil/R1".to_owned(),
            head_oid: "abc123".to_owned(),
            base_ref: "main".to_owned(),
            is_draft: false,
            is_cross_repository: false,
            mergeable: "MERGEABLE".to_owned(),
            merge_state: String::new(),
            auto_merge: false,
            review_decision: String::new(),
            checks_state: "passing".to_owned(),
            checks: Vec::new(),
            additions: 5,
            deletions: 2,
            changed_files: 1,
            created_at: String::new(),
            updated_at: String::new(),
        },
        Vec::new(),
        &[],
    );
    {
        let mut inner = lock(&mgr.inner);
        inner.by_path.insert(
            repo_key.clone(),
            RepoSyncState {
                items: vec![issue_42, issue_99, pr_90],
                last_synced: Some(1_000),
                ..RepoSyncState::default()
            },
        );
    }

    let closed_issues = mgr.prune_merged_pr(dir.path(), Some(90), &[], true);
    assert_eq!(closed_issues, vec![42]);

    let inner = lock(&mgr.inner);
    let state = inner.by_path.get(&repo_key).unwrap();
    assert_eq!(
        state
            .items
            .iter()
            .map(|i| (i.kind, i.number))
            .collect::<Vec<_>>(),
        vec![(WorkKind::Issue, 99)],
        "PR #90 and its closing issue #42 were pruned; #99 remains"
    );
    assert_eq!(state.merged_here, [90], "what the page says it merged");
    assert!(
        state
            .pending_closed
            .iter()
            .any(|&(k, n, _)| k == WorkKind::PullRequest && n == 90)
    );
    assert!(
        state
            .pending_closed
            .iter()
            .any(|&(k, n, _)| k == WorkKind::Issue && n == 42)
    );
}

#[test]
fn record_opened_pr_inserts_draft_pr_links_closing_issue_and_survives_stale_sync() {
    let dir = crate::testing::TempDir::new("hub-record-opened-pr");
    let repo_key = canonical_or_raw(&dir.path().to_string_lossy());
    let mgr = test_manager();
    let issue_42 = evaluate_issue(
        &repo_key,
        "o/r",
        sample_issue(42, "Missing PR description", &[]),
        Vec::new(),
        &[],
    );
    mgr.seed_snapshot(&repo_key, vec![issue_42.clone()]);

    let opened = crate::run::OpenedPullRequest {
        number: 91,
        url: "https://github.com/o/r/pull/91".to_owned(),
        title: "Missing PR description (#42)".to_owned(),
        body: "Closes #42\n\n### Summary\nPopulates PR body from run log.".to_owned(),
        head_ref: "postil/R1".to_owned(),
        head_oid: "abc123".to_owned(),
        base_ref: "main".to_owned(),
        is_draft: true,
        changed_files: 3,
    };
    let matched = mgr.record_opened_pr(dir.path(), &opened);
    assert_eq!(matched.as_deref(), Some(repo_key.as_str()));

    let view = mgr.view();
    let pr = view
        .items
        .iter()
        .find(|i| i.kind == WorkKind::PullRequest && i.number == 91)
        .expect("opened PR should immediately appear in Hub view");
    assert!(pr.is_draft);
    assert_eq!(pr.changed_files, 3);
    assert_eq!(pr.linked_issues, vec![42]);

    let issue = view
        .items
        .iter()
        .find(|i| i.kind == WorkKind::Issue && i.number == 42)
        .expect("issue #42 still in Hub view");
    assert_eq!(
        issue.linked_pr.as_ref().map(|l| l.number),
        Some(91),
        "issue should immediately link to the newly opened draft PR"
    );

    // A stale sync that omits PR #91 still keeps it via `pending_created` during the grace window.
    let mut inner = lock(&mgr.inner);
    let state = inner.by_path.get_mut(&repo_key).unwrap();
    let mut stale = vec![issue_42];
    merge_created(&mut state.pending_created, &mut stale, now_secs());
    assert!(
        stale
            .iter()
            .any(|i| i.kind == WorkKind::PullRequest && i.number == 91),
        "stale sync must not drop newly opened PR during grace window"
    );
}

#[test]
fn record_opened_pr_preserves_existing_pr_and_unsynced_open_issue_state() {
    let dir = crate::testing::TempDir::new("hub-record-opened-pr-guards");
    let repo_key = canonical_or_raw(&dir.path().to_string_lossy());
    let mgr = test_manager();
    // Register the repo as monitored without having completed its first sync yet.
    lock(&mgr.inner).repos.push(MonitoredRepo {
        path: repo_key.clone(),
        selected: true,
        added_at: 1,
    });

    // 1. On an unsynced repo (`has_synced_once == false`), inserting an opened PR must NOT make
    // `open_issue_numbers` return `Some(empty)`, which would retire plans for still-open issues.
    let opened = crate::run::OpenedPullRequest {
        number: 91,
        url: "https://github.com/o/r/pull/91".to_owned(),
        title: "Fresh draft PR".to_owned(),
        body: "Closes #42".to_owned(),
        head_ref: "postil/R1".to_owned(),
        head_oid: "abc123".to_owned(),
        base_ref: "main".to_owned(),
        is_draft: true,
        changed_files: 2,
    };
    assert_eq!(
        mgr.record_opened_pr(dir.path(), &opened).as_deref(),
        Some(repo_key.as_str())
    );
    assert!(
        mgr.open_issue_numbers(dir.path()).is_none(),
        "unsynced repo with a recorded PR must still report None for open_issue_numbers"
    );

    // 2. If PR #91 is already cached as ready-for-review with checks, a duplicate
    // `record_opened_pr` call must NOT clobber it back into a draft stub with empty checks.
    {
        let mut inner = lock(&mgr.inner);
        let state = inner.by_path.get_mut(&repo_key).unwrap();
        let pr = state
            .items
            .iter_mut()
            .find(|i| i.kind == WorkKind::PullRequest && i.number == 91)
            .unwrap();
        pr.is_draft = false;
        pr.checks = vec![github::GhCheck {
            name: "clippy".to_owned(),
            status: "COMPLETED".to_owned(),
            conclusion: "SUCCESS".to_owned(),
            details_url: String::new(),
            workflow_name: String::new(),
        }];
    }

    mgr.record_opened_pr(dir.path(), &opened);
    let view = mgr.view();
    let pr = view
        .items
        .iter()
        .find(|i| i.kind == WorkKind::PullRequest && i.number == 91)
        .unwrap();
    assert!(!pr.is_draft, "existing non-draft PR must not be clobbered");
    assert_eq!(
        pr.checks.len(),
        1,
        "existing PR checks must not be wiped by a duplicate stub insert"
    );
}

/// `bug` in the query made two memories of other repositories strong matches for an issue.
#[test]
fn a_recall_asks_by_the_title_and_the_labels_that_name_a_subject() {
    let labels = |labels: &[&str]| labels.iter().map(|&l| l.to_owned()).collect::<Vec<_>>();
    assert_eq!(
        recall_query(
            "Lend with no copy",
            &labels(&["Bug", "catalog", "help wanted"])
        ),
        "Lend with no copy catalog"
    );
    assert_eq!(recall_query("Lend", &[]), "Lend");
}

/// A draft marked ready (2026-12-17) kept the checks CI had skipped for it, and a push those of
/// the commit before: "Ready to merge", while the real ones were about to start.
#[test]
fn a_pull_request_postil_changed_is_settling_until_its_checks_are_told_and_followed_until_they_end()
{
    let now = 100_000;
    let pr = |head: &str, checks: Option<&str>| {
        let mut item = evaluate_issue("/r", "o/r", sample_issue(7, "t", &[]), vec![], &[]);
        item.kind = WorkKind::PullRequest;
        item.head_oid = Some(head.to_owned());
        item.checks_state = checks.map(str::to_owned);

        item
    };

    let state = |item: HubItem, full_fetch: u64, stale_head: Option<&str>| RepoSyncState {
        items: vec![item],
        last_full_fetch: Some(full_fetch),
        followed: vec![follow::Followed {
            number: 7,
            since: now,
            stale_head: stale_head.map(str::to_owned),
        }],
        ..synced_state(now)
    };

    let told = now + follow::CHECKS_GRACE_SECS;
    let says = |state: &RepoSyncState, at: u64| {
        (
            state.is_settling(&state.items[0], at),
            state.is_following(at),
        )
    };

    let early = state(pr("a", Some("success")), told - 1, None);
    assert_eq!(says(&early, told), (true, true), "fetched too soon");
    assert!(!early.etag_shortcut_allowed(told, FULL_REFRESH_SECS));

    let done = state(pr("a", Some("success")), told, None);
    assert_eq!(says(&done, told), (false, false));
    assert!(done.etag_shortcut_allowed(told, FULL_REFRESH_SECS));

    let runs = state(pr("a", Some("pending")), told, None);
    assert_eq!(says(&runs, told), (false, true), "its checks run");

    let mut unknown = state(pr("a", Some("success")), told, None);
    unknown.items[0].mergeable = Some("UNKNOWN".to_owned());
    assert_eq!(says(&unknown, told), (false, true));

    let old = state(pr("a", Some("success")), told, Some("a"));
    assert_eq!(says(&old, told), (true, true), "the commit before the push");

    // Whoever pushed it: the checks are those of what would be merged.
    let newer = state(pr("c", Some("success")), told, Some("a"));
    assert_eq!(says(&newer, told), (false, false));

    let end = now + follow::FOLLOW_FOR_SECS;
    assert_eq!(says(&old, end - 1), (true, true));
    assert_eq!(says(&old, end), (false, false), "not for ever");
    assert_eq!(says(&old, now - 1), (false, false), "the clock went back");

    // Another pull request's, and an issue's, are as they were.
    let mut other = state(pr("a", Some("pending")), told - 1, None);
    other.items[0].number = 8;
    assert_eq!(says(&other, told), (false, false));

    let mut issue = state(pr("a", Some("pending")), told - 1, None);
    issue.items[0].kind = WorkKind::Issue;
    assert_eq!(says(&issue, told), (false, false));

    // A pull request's head is said to be known since its last full fetch started, but not
    // while it settles, nor an issue's, nor before a full fetch.
    let head_as_of = |mut state: RepoSyncState, heads: Option<u64>, at: u64| {
        state.heads_read_at = heads;
        let shown = &state.shown_items(at)[0];
        assert_eq!(shown.settling, state.is_settling(&state.items[0], at));

        shown.head_as_of
    };

    let fetched = told - 5;
    assert_eq!(
        head_as_of(state(pr("c", None), told, None), Some(fetched), told),
        Some(fetched)
    );
    assert_eq!(
        head_as_of(state(pr("a", None), told, Some("a")), Some(fetched), told),
        None
    );
    assert_eq!(head_as_of(issue, Some(fetched), told), None);
    assert_eq!(
        head_as_of(state(pr("c", None), told, None), None, told),
        None
    );
}

#[test]
fn a_followed_repository_is_synced_every_few_seconds_but_still_backs_off() {
    let manager = test_manager();
    let repo = crate::testing::TempDir::new("hub-follow");
    let path = canonical_or_raw(&repo.path().to_string_lossy());
    let mut pr = evaluate_issue(&path, "o/r", sample_issue(7, "t", &[]), vec![], &[]);
    pr.kind = WorkKind::PullRequest;
    pr.head_oid = Some("a".to_owned());

    // Read first, so that the head compared is that of the number followed.
    let mut other = pr.clone();
    other.number = 8;
    other.head_oid = Some("z".to_owned());
    manager.seed_snapshot(&path, vec![other, pr]);
    manager.take_wake();
    assert!(manager.next_due_wait(600).as_secs() > follow::FOLLOW_SECS);

    let url = "https://github.com/o/r/pull/7";
    manager.follow_pr(&path, url, Some("b"));
    assert!(
        manager.take_wake(),
        "read at once, not at the next interval"
    );
    assert!(manager.next_due_wait(600).as_secs() <= follow::FOLLOW_SECS);
    {
        let mut inner = lock(&manager.inner);
        let state = inner.by_path.get_mut(&path).unwrap();
        assert_eq!(state.followed[0].stale_head.as_deref(), Some("a"));
        assert!(state.full_fetch_wanted);

        let synced = now_secs();
        state.last_synced = Some(synced);
        assert!(!state.is_due(synced + follow::FOLLOW_SECS - 1, 600));
        assert!(state.is_due(synced + follow::FOLLOW_SECS, 600));
        state.next_retry_at = synced + 120;
        assert!(!state.is_due(synced + follow::FOLLOW_SECS, 600));
        state.next_retry_at = 0;
    }

    // The Hub read the pushed commit already: nothing it holds is of before. Once per number.
    manager.follow_pr(&path, "7", Some("a"));
    {
        let inner = lock(&manager.inner);
        let followed = &inner.by_path[&path].followed;
        assert_eq!(followed.len(), 1);
        assert_eq!(followed[0].stale_head, None);
    }

    // Not a repository the scheduler leaves alone: its wait would never end.
    lock(&manager.inner)
        .by_path
        .get_mut(&path)
        .unwrap()
        .followed = Vec::new();
    lock(&manager.inner).repos[0].selected = false;
    manager.follow_pr(&path, "7", None);
    assert_eq!(lock(&manager.inner).by_path[&path].followed, Vec::new());
}

#[test]
fn a_full_fetch_is_owed_each_interval_with_autopilot_on_and_each_15_minutes_with_it_off() {
    let pace = |interval_secs, autopilot| SyncPace {
        interval_secs,
        autopilot,
    };
    assert_eq!(pace(60, true).full_refresh_secs(), 60);
    assert_eq!(pace(90, true).full_refresh_secs(), 90);
    assert_eq!(
        pace(30, true).full_refresh_secs(),
        MIN_FULL_REFRESH_SECS,
        "a minute at the least"
    );
    assert_eq!(pace(30, false).full_refresh_secs(), FULL_REFRESH_SECS);
    assert_eq!(pace(60, false).full_refresh_secs(), FULL_REFRESH_SECS);
    assert_eq!(
        pace(3_600, true).full_refresh_secs(),
        FULL_REFRESH_SECS,
        "never longer than with Autopilot off"
    );
    assert_eq!(pace(3_600, false).full_refresh_secs(), FULL_REFRESH_SECS);

    let now = 100_000;
    let mut state = synced_state(now);
    state.last_full_fetch = Some(now - 59);
    assert!(state.etag_shortcut_allowed(now, 60));
    state.last_full_fetch = Some(now - 60);
    assert!(!state.etag_shortcut_allowed(now, 60));
    assert!(state.etag_shortcut_allowed(now, FULL_REFRESH_SECS));
}

#[test]
fn the_pace_is_the_autopilot_settings_interval_and_switch() {
    let mut autopilot = crate::settings::AutopilotSettings::default();
    assert_eq!(
        SyncPace::of(&autopilot),
        SyncPace {
            interval_secs: 600,
            autopilot: false,
        }
    );
    autopilot.enabled = true;
    autopilot.sync_interval_secs = 45;
    assert_eq!(
        SyncPace::of(&autopilot),
        SyncPace {
            interval_secs: 45,
            autopilot: true,
        }
    );
}

#[test]
fn a_host_is_github_s_when_it_names_github_or_is_an_enterprise_cloud_tenant() {
    for host in [
        "github.com",
        "GitHub.com",
        "github.corp.example",
        "github-work",
        "acme.ghe.com",
    ] {
        assert!(is_github_host(host), "{host}");
    }
    for host in [
        "gitlab.com",
        "bitbucket.org",
        "codeberg.org",
        "ghe.com.evil",
        "git.corp",
    ] {
        assert!(!is_github_host(host), "{host}");
    }
}

/// The other window removed the project this one opens: the file is read first, so it is
/// listed again, under the lock, and the other window's list keeps it.
#[test]
fn a_project_opened_after_the_other_window_removed_it_is_listed_again() {
    let dir = crate::testing::TempDir::new("hub-watch-two-windows");
    let file = dir.path().join("hub.json");
    let manager = || {
        let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
        HubManager::new(
            Some(file.clone()),
            scanner(),
            crate::memory::Memory::new(scanner()),
            Arc::new(|| {}),
        )
    };

    let root = dir.path().join("repo");
    std::fs::create_dir(&root).unwrap();

    let repo = Arc::new(Repo::init(&root).unwrap());
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["remote", "add", "origin", "https://github.com/o/r.git"])
        .status()
        .unwrap();
    assert!(status.success());

    let key = repo.root().to_string_lossy().into_owned();
    let (one, two) = (manager(), manager());

    assert!(one.watch_opened(&repo));
    two.remove_repo(&key);
    assert!(one.watch_opened(&repo), "removed elsewhere");
    two.follow_file();
    assert!(two.is_monitored(&key));
    assert!(
        lock(&manager().inner)
            .repos
            .iter()
            .any(|r| r.path == key && r.selected)
    );
}

/// A repository kept under another path to the same folder goes with all that was kept for it,
/// its events included, here and on disk, and the page is told once. The others stay, and
/// removing what is not listed tells nobody.
#[test]
fn a_repository_removed_by_another_path_takes_its_events_and_tells_the_page() {
    let dir = crate::testing::TempDir::new("hub-remove-alias");
    let root = dir.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir(&root).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&root, &link).unwrap();
    let alias = link.to_string_lossy().into_owned();

    let nudges = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let open = || {
        let counted = Arc::clone(&nudges);
        let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
        HubManager::new(
            Some(dir.path().join("hub.json")),
            scanner(),
            crate::memory::Memory::new(scanner()),
            Arc::new(move || {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        )
    };
    let told = || nudges.swap(0, std::sync::atomic::Ordering::SeqCst);

    // `/quiet` raised no event; `/unlisted` left one behind.
    let manager = open();
    let opened = Arc::new(Repo::init(&root).unwrap());
    {
        let mut inner = lock(&manager.inner);
        for path in [alias.as_str(), "/gone", "/kept", "/quiet"] {
            inner.repos.push(MonitoredRepo {
                path: path.to_owned(),
                selected: true,
                added_at: 1,
            });
            inner
                .by_path
                .insert(path.to_owned(), RepoSyncState::default());
            inner
                .repo_cache
                .insert(path.to_owned(), Arc::clone(&opened));
        }

        let mut seq = 0;
        for path in [alias.as_str(), "/gone", "/kept", "/unlisted"] {
            let issue = evaluate_issue(path, "o/r", sample_issue(1, "t", &[]), vec![], &[]);
            let raised = events::tests::diff_items(&[], &[issue], 1, &mut seq);
            assert_eq!(raised.len(), 1);
            inner.events.push_many(raised);
        }
        inner.events.save(&dir.path().join("hub-events.json"));
    }

    let kept_by = |manager: &HubManager| {
        let inner = lock(&manager.inner);
        let listed: Vec<String> = inner.repos.iter().map(|r| r.path.clone()).collect();
        let mut raised: Vec<String> = inner
            .events
            .all()
            .into_iter()
            .map(|e| e.repo_path)
            .collect();
        raised.sort();

        (listed, raised)
    };
    // What `remove` leaves listed and raised, the same here and when Postil starts again.
    let remove = |path: &str| {
        manager.remove_repo(path);
        let told = told();
        let left = kept_by(&manager);
        assert_eq!(kept_by(&open()), left, "on disk, {path} removed");

        // The list is in this order too: what is kept for each goes and stays with it.
        let inner = lock(&manager.inner);
        let mut synced: Vec<String> = inner.by_path.keys().cloned().collect();
        let mut cached: Vec<String> = inner.repo_cache.keys().cloned().collect();
        synced.sort();
        cached.sort();
        assert_eq!(synced, left.0);
        assert_eq!(cached, left.0);

        (left, told)
    };
    let left = |listed: &[&str], raised: &[&str]| {
        let owned = |paths: &[&str]| paths.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>();

        (owned(listed), owned(raised))
    };

    assert_eq!(
        remove(&root.to_string_lossy()),
        (
            left(
                &["/gone", "/kept", "/quiet"],
                &["/gone", "/kept", "/unlisted"]
            ),
            1
        )
    );

    // A folder no longer on disk has no real path to compare: a slash at the end is no
    // difference all the same.
    assert_eq!(
        remove("/gone/"),
        (left(&["/kept", "/quiet"], &["/kept", "/unlisted"]), 1)
    );

    // Either the list or the events changing is news; neither is none.
    assert_eq!(
        remove("/quiet"),
        (left(&["/kept"], &["/kept", "/unlisted"]), 1)
    );
    assert_eq!(remove("/unlisted"), (left(&["/kept"], &["/kept"]), 1));
    assert_eq!(remove("/never-listed"), (left(&["/kept"], &["/kept"]), 0));

    // So is a change of another window's, read with the removal.
    open().set_selected("/kept", false);
    told();
    assert_eq!(remove("/never-listed"), (left(&["/kept"], &["/kept"]), 1));
}

/// Another window recorded an event after this one read the file: this one does not hold it,
/// and removing the repository takes it off the disk all the same.
#[test]
fn a_repository_removed_takes_the_events_only_another_window_holds() {
    let dir = crate::testing::TempDir::new("hub-remove-foreign-events");
    let events_file = dir.path().join("hub-events.json");
    let open = || {
        let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
        HubManager::new(
            Some(dir.path().join("hub.json")),
            scanner(),
            crate::memory::Memory::new(scanner()),
            Arc::new(|| {}),
        )
    };

    let manager = open();
    let mut seq = 0;
    let mut theirs = Vec::new();
    for path in ["/removed", "/kept"] {
        lock(&manager.inner).repos.push(MonitoredRepo {
            path: path.to_owned(),
            selected: true,
            added_at: 1,
        });
        let issue = evaluate_issue(path, "o/r", sample_issue(1, "t", &[]), vec![], &[]);
        theirs.extend(events::tests::diff_items(&[], &[issue], 1, &mut seq));
    }
    events::save_events_file(&events_file, theirs, &[]);

    manager.remove_repo("/removed");

    let on_disk: Vec<String> = lock(&open().inner)
        .events
        .all()
        .into_iter()
        .map(|e| e.repo_path)
        .collect();
    assert_eq!(on_disk, ["/kept"]);
}

#[test]
fn trailing_slashes_are_trimmed_but_the_root_stays() {
    for (path, trimmed) in [
        ("/a/", "/a"),
        ("/a//", "/a"),
        ("/a", "/a"),
        ("/", "/"),
        ("", ""),
    ] {
        assert_eq!(super::cache::trim_trailing_slashes(path), trimmed);
    }
}

/// Runs `git` in `dir`, as an engineer who commits.
fn git_in(dir: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// A fork kept on another forge, whose `upstream` is on GitHub, is listed when opened: `gh`
/// lists that remote's issues. A linked worktree of a listed clone is not, nor the clone when
/// a worktree of it is listed: its issues are on the Hub already, and would show twice.
#[test]
fn a_project_opened_is_listed_for_any_github_remote_but_not_beside_its_own_clone() {
    let dir = crate::testing::TempDir::new("hub-watch-worktree");
    let manager = test_manager();
    let root = dir.path().join("clone");
    std::fs::create_dir(&root).unwrap();

    let clone = Arc::new(Repo::init(&root).unwrap());

    git_in(
        &root,
        &[
            "remote",
            "add",
            "origin",
            "git@gitlab.com:o/github-tools.git",
        ],
    );
    assert!(!manager.watch_opened(&clone), "only a GitLab origin");
    git_in(
        &root,
        &["remote", "add", "upstream", "https://github.com/o/r.git"],
    );
    assert!(manager.watch_opened(&clone), "a GitHub upstream");

    git_in(&root, &["commit", "--allow-empty", "-m", "first"]);

    let linked = dir.path().join("linked");
    git_in(
        &root,
        &["worktree", "add", "-b", "side", &linked.to_string_lossy()],
    );

    let worktree = Arc::new(Repo::open(&linked).unwrap());
    assert!(!manager.watch_opened(&worktree), "its clone is listed");
    assert!(!manager.is_monitored(&worktree.root().to_string_lossy()));

    manager.remove_repo(&clone.root().to_string_lossy());
    assert!(
        manager.watch_opened(&worktree),
        "its clone is not listed now"
    );
    assert!(!manager.watch_opened(&clone), "a worktree of it is listed");
}
