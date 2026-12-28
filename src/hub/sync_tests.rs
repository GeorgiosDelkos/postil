//! A sync against a fake `gh`: a shell script first on the search path, which answers
//! `gh api` (the events check) and the issue and pull request lists from files beside it
//! and logs every call. While `<key>.hold` is there, it says it started (`<key>.started`)
//! and waits before it answers.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::mpsc;

use super::*;
use crate::testing::{TempDir, wait_while_in_stub};

const FAKE_GH: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/calls"
case "$1 $2" in
"api -i") key=api ;;
"api graphql") key=graphql ;;
"issue list") key=issues ;;
"pr list") key=prs ;;
"issue create") key=create; cat > "$dir/create.body" ;;
"issue view") key=view ;;
"run view") key=runlog ;;
*) exit 0 ;;
esac
if [ -f "$dir/$key.hold" ]; then
  : > "$dir/$key.started"
  @hold@
fi
cat "$dir/$key.out" 2>/dev/null
cat "$dir/$key.err" >&2 2>/dev/null
exit "$(cat "$dir/$key.code" 2>/dev/null || echo 0)"
"#;

struct Fake {
    dir: TempDir,
    repo: String,
    hub: HubManager,
    events: mpsc::Receiver<Vec<HubEvent>>,
    /// How many times the pages were told the Hub changed.
    told: Arc<std::sync::atomic::AtomicUsize>,
    /// The search path `gh` is found on, the fake's directory first.
    path: std::ffi::OsString,
}

impl Fake {
    fn new(name: &str) -> Self {
        Self::with_memory(name, None)
    }

    /// A fake whose search path also holds a `hippius-mem` running `memory`, a shell
    /// script's body, when one is given.
    fn with_memory(name: &str, memory: Option<&str>) -> Self {
        let dir = TempDir::new(name);
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let hold = wait_while_in_stub(r#"[ -f "$dir/$key.hold" ]"#);
        fs::write(bin.join("gh"), FAKE_GH.replace("@hold@", &hold)).unwrap();
        fs::set_permissions(bin.join("gh"), fs::Permissions::from_mode(0o755)).unwrap();
        if let Some(body) = memory {
            let program = bin.join(crate::memory::PROGRAM);
            fs::write(&program, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();

        let root = dir.path().join("repo");
        fs::create_dir(&root).unwrap();

        let repo = Repo::init(&root).unwrap();

        // `gh` runs with this search path alone: the system's follows, for `cat`.
        let mut dirs = vec![bin];
        dirs.extend(std::env::split_paths(
            &std::env::var_os("PATH").expect("PATH is set"),
        ));
        let path = std::env::join_paths(dirs).unwrap();
        let scanner = || {
            crate::agents::Scanner::new({
                let path = path.clone();
                move || path.clone()
            })
        };

        let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let telling = Arc::clone(&told);
        let hub = HubManager::new(
            None,
            scanner(),
            crate::memory::Memory::new(scanner()).with_home(&home, None),
            Arc::new(move || {
                telling.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        );

        let (sender, events) = mpsc::channel();
        hub.set_event_listener(Arc::new(move |events: &[HubEvent], _: &[HubItem]| {
            drop(sender.send(events.to_vec()));
        }));

        let repo = repo.root().to_string_lossy().into_owned();

        // GitHub reads the repository's issue dependencies, and none blocks an issue: one
        // not read would hold every new issue as blocked.
        fs::write(
            dir.path().join("bin/graphql.out"),
            r#"{"data":{"own":{"issues":{"nodes":[]}}}}"#,
        )
        .unwrap();

        Self {
            dir,
            repo,
            hub,
            events,
            told,
            path,
        }
    }

    fn answer(&self, key: &str, out: &str, err: &str, code: i32) {
        let bin = self.dir.path().join("bin");
        fs::write(bin.join(format!("{key}.out")), out).unwrap();
        fs::write(bin.join(format!("{key}.err")), err).unwrap();
        fs::write(bin.join(format!("{key}.code")), code.to_string()).unwrap();
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.dir.path().join("bin/calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Runs one sync as the scheduler would, and returns the repository's state after it.
    fn sync(&self, force: bool) -> RepoSyncState {
        self.sync_using(force, false)
    }

    /// [`Fake::sync`], with team memory asked for when `use_memory`.
    fn sync_using(&self, force: bool, use_memory: bool) -> RepoSyncState {
        let generation = {
            let mut inner = lock(&self.hub.inner);
            let state = inner.by_path.entry(self.repo.clone()).or_default();
            state.syncing = true;
            state.generation += 1;
            state.generation
        };
        self.hub.run_sync(&self.repo, generation, use_memory, force);
        let inner = lock(&self.hub.inner);
        let state = &inner.by_path[&self.repo];

        RepoSyncState {
            items: state.items.clone(),
            last_synced: state.last_synced,
            error: state.error.clone(),
            has_synced_once: state.has_synced_once,
            consecutive_errors: state.consecutive_errors,
            next_retry_at: state.next_retry_at,
            events_etag: state.events_etag.clone(),
            last_full_fetch: state.last_full_fetch,
            ..RepoSyncState::default()
        }
    }
}

fn issues(numbers: &[u64]) -> String {
    let entries: Vec<String> = numbers
        .iter()
        .map(|n| {
            format!(
                r#"{{"number":{n},"title":"Issue {n}","url":"https://github.com/o/r/issues/{n}","updatedAt":"2026-12-01T00:00:0{n}Z"}}"#
            )
        })
        .collect();
    format!("[{}]", entries.join(","))
}

#[test]
fn a_sync_fetches_diffs_into_events_and_skips_the_lists_on_a_304() {
    let fake = Fake::new("hub-sync");
    fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"1\"\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);

    let first = fake.sync(false);
    assert_eq!(first.error, None);
    assert_eq!(first.items.len(), 1);
    assert!(first.has_synced_once && first.last_full_fetch.is_some());

    // No item yet tells the repository's host, which `gh api` needs: no check, no etag.
    assert_eq!(first.events_etag, None);
    assert!(
        !fake.calls().iter().any(|call| call.starts_with("api -i")),
        "{:?}",
        fake.calls()
    );
    assert!(
        fake.events.try_recv().is_err(),
        "a first sync reports no events"
    );

    let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
    assert_eq!(cached.items.len(), 1, "the snapshot is cached on disk");

    // A new issue: the check asks the items' host, and the diff becomes an event.
    fake.answer("issues", &issues(&[1, 2]), "", 0);
    let second = fake.sync(false);
    assert_eq!(second.items.len(), 2);
    assert_eq!(second.events_etag.as_deref(), Some("W/\"1\""));

    // A sync is shown done before its events reach the listener.
    let events = fake
        .events
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(
        (events[0].number, events[0].event_kind),
        (2, HubEventKind::IssueOpened)
    );
    assert_eq!(
        fake.calls()
            .iter()
            .filter(|call| call.starts_with("api -i"))
            .collect::<Vec<_>>(),
        ["api -i repos/{owner}/{repo}/events?per_page=1 --hostname github.com"]
    );

    // The next check sends the etag it has.
    fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"2\"\n\n[]", "", 0);
    let changed = fake.sync(false);
    assert_eq!(changed.events_etag.as_deref(), Some("W/\"2\""));
    assert!(
        fake.calls()
            .iter()
            .any(|call| call.contains("If-None-Match: W/\"1\"")),
        "{:?}",
        fake.calls()
    );

    // Nothing changed on GitHub: no list is fetched.
    fake.answer("api", "HTTP/2.0 304 Not Modified\n\n", "gh: HTTP 304\n", 1);
    let lists = || {
        fake.calls()
            .iter()
            .filter(|call| call.starts_with("issue list"))
            .count()
    };

    let queries = || {
        fake.calls()
            .iter()
            .filter(|call| call.starts_with("api graphql"))
            .count()
    };

    let before = lists();
    let asked = queries();
    let third = fake.sync(false);

    assert_eq!(lists(), before, "a 304 skips the lists");
    assert_eq!(queries(), asked, "and the blockers' query");
    assert_eq!(third.items.len(), 2);

    // Forced, the lists are fetched whatever the events say; the check still sends its
    // etag, so an unchanged feed costs no rate limit.
    fake.sync(true);
    assert_eq!(lists(), before + 1);
    assert_eq!(queries(), asked + 1, "one blockers' query a full fetch");

    let last_check = fake
        .calls()
        .into_iter()
        .rfind(|call| call.starts_with("api -i"))
        .unwrap();
    assert!(
        last_check.contains("If-None-Match: W/\"2\""),
        "{last_check}"
    );

    // Marked ready here, which the events feed does not list: the next sync reads GitHub
    // again, though the feed is unchanged. So it does with the repository's path written
    // another way, as the page may send it.
    fake.hub.mark_ready(&format!("{}/.", fake.repo), "7");
    let marked = fake.sync(false);

    assert_eq!(lists(), before + 2, "a full fetch after Mark ready");
    assert_eq!(marked.items.len(), 2);
    fake.sync(false);
    assert_eq!(lists(), before + 2, "and only once");

    // A full fetch longer ago than `FULL_REFRESH_SECS`: the lists are read again, though
    // the feed is unchanged, so what it never lists (checks ending) is seen.
    let then = now_secs() - FULL_REFRESH_SECS;
    lock(&fake.hub.inner)
        .by_path
        .get_mut(&fake.repo)
        .unwrap()
        .last_full_fetch = Some(then);
    age_cached_fetch(&fake, then);
    fake.sync(false);
    assert_eq!(lists(), before + 3, "a full fetch once the last is old");
}

/// Writes `fake`'s cache again with its full fetch made at `then`, as this window's state
/// is set to have it: else the cache, written as the fetch landed, would read as another
/// window's later one.
fn age_cached_fetch(fake: &Fake, then: u64) {
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let cache = load_repo_cache(&repo).expect("a cache is written");
    save_repo_cache(
        &repo,
        cache.synced_at,
        &cache.items,
        SyncMarks {
            events_etag: cache.events_etag,
            full_fetch: Some((then, then)),
            ..SyncMarks::default()
        },
    );
}

#[test]
fn a_failed_sync_keeps_the_items_and_backs_off_longer_each_time() {
    let fake = Fake::new("hub-sync-fail");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    fake.sync(false);

    fake.answer("issues", "", "gh: HTTP 502\n", 1);
    let failed = fake.sync(true);
    assert_eq!(failed.items.len(), 1, "the last snapshot stays");
    assert!(
        failed.error.as_deref().is_some_and(|e| e.contains("502")),
        "{failed:?}"
    );
    assert_eq!(failed.consecutive_errors, 1);

    let first_wait = failed.next_retry_at.saturating_sub(now_secs());
    let again = fake.sync(true);
    assert_eq!(again.consecutive_errors, 2);
    assert!(again.next_retry_at.saturating_sub(now_secs()) > first_wait);

    fake.answer("issues", &issues(&[1]), "", 0);
    let recovered = fake.sync(true);
    assert_eq!((recovered.error, recovered.consecutive_errors), (None, 0));

    // A sync whose generation moved on (the repository was removed meanwhile) changes
    // nothing.
    lock(&fake.hub.inner)
        .by_path
        .get_mut(&fake.repo)
        .unwrap()
        .generation = 99;
    fake.answer("issues", "", "gh: HTTP 502\n", 1);
    fake.hub.run_sync(&fake.repo, 1, false, true);
    assert_eq!(lock(&fake.hub.inner).by_path[&fake.repo].error, None);
}

/// A full fetch asked for (Mark ready, a Sync all that found a sync under way) is taken as
/// the next sync begins: when that sync fails, its retry still fetches in full, though the
/// events feed says nothing changed.
#[test]
fn a_full_fetch_asked_for_is_still_owed_after_a_sync_that_failed() {
    let fake = Fake::new("hub-wanted-failed");
    fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"1\"\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    fake.sync(false);

    // The items tell the host now: this one leaves an etag to ask with.
    assert_eq!(fake.sync(false).events_etag.as_deref(), Some("W/\"1\""));
    fake.answer("api", "HTTP/2.0 304 Not Modified\n\n", "gh: HTTP 304\n", 1);
    let lists = || {
        fake.calls()
            .iter()
            .filter(|call| call.starts_with("issue list"))
            .count()
    };
    let before = lists();

    fake.sync(false);
    assert_eq!(lists(), before, "the 304 skips the lists");

    fake.hub.mark_ready(&fake.repo, "7");
    fake.answer("issues", "", "gh: HTTP 502\n", 1);
    assert!(fake.sync(false).error.is_some());
    assert_eq!(lists(), before + 1, "the full fetch, which failed");
    fake.answer("issues", &issues(&[1]), "", 0);
    assert_eq!(fake.sync(false).error, None);
    assert_eq!(
        lists(),
        before + 2,
        "fetched in full again, not left to the 304"
    );
    fake.sync(false);
    assert_eq!(lists(), before + 2, "and only once");

    // A forced sync (Sync all) takes no flag, and is owed as well when it fails.
    fake.answer("issues", "", "gh: HTTP 502\n", 1);
    assert!(fake.sync(true).error.is_some());
    fake.answer("issues", &issues(&[1]), "", 0);
    assert_eq!(fake.sync(false).error, None);
    assert_eq!(
        lists(),
        before + 4,
        "the forced fetch and its retry, in full"
    );
}

/// A sync that fails with no full fetch asked for owes none: its retry may trust an unchanged
/// events feed, as the sync that failed could, and not ask GitHub for both lists while it
/// is refusing calls.
#[test]
fn a_sync_that_failed_with_no_full_fetch_asked_for_owes_none() {
    let fake = Fake::new("hub-unwanted-failed");
    fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"1\"\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    fake.sync(false);
    assert_eq!(fake.sync(false).events_etag.as_deref(), Some("W/\"1\""));

    let lists = || {
        fake.calls()
            .iter()
            .filter(|call| call.starts_with("issue list"))
            .count()
    };

    // The lists fail when they are fetched; nothing asked for them.
    fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"2\"\n\n[]", "", 0);
    fake.answer("issues", "", "gh: HTTP 502\n", 1);
    assert!(fake.sync(false).error.is_some());

    let before = lists();

    fake.answer("api", "HTTP/2.0 304 Not Modified\n\n", "gh: HTTP 304\n", 1);
    fake.answer("issues", &issues(&[1]), "", 0);
    assert_eq!(fake.sync(false).error, None);
    assert_eq!(lists(), before, "the 304 skips the lists");
}

/// Monitors the fake's repository, unselected, without the sync `add_repo` starts.
fn monitor(fake: &Fake) {
    lock(&fake.hub.inner).repos.push(MonitoredRepo {
        path: fake.repo.clone(),
        selected: false,
        added_at: 1,
    });
}

#[test]
fn an_issue_made_while_its_repository_was_removed_is_kept_nowhere() {
    let fake = Fake::new("hub-create-removed");
    monitor(&fake);
    fake.answer(
        "create",
        "Creating issue\nhttps://github.com/o/r/issues/9\n",
        "",
        0,
    );
    fake.answer("view", "", "gh: HTTP 502\n", 1);
    let bin = fake.dir.path().join("bin");
    fs::write(bin.join("create.hold"), "").unwrap();
    std::thread::scope(|scope| {
        let made = scope.spawn(|| {
            fake.hub.create_issue(
                &fake.repo,
                &github::NewIssue {
                    title: "Crash",
                    body: "",
                    labels: &[],
                },
                false,
            )
        });

        while !bin.join("create.started").exists() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        fake.hub.remove_repo(&fake.repo);
        fs::remove_file(bin.join("create.hold")).unwrap();
        assert_eq!(made.join().unwrap().unwrap().number, 9, "it was made");
    });

    let inner = lock(&fake.hub.inner);
    assert_eq!(inner.repos, []);
    assert!(
        !inner.by_path.contains_key(&fake.repo),
        "no state outlives the removal"
    );
}

/// The other window unselected the repository while GitHub made the issue: selecting it
/// again changes the list, so it waits for the file's lock and keeps the other's change.
#[test]
fn an_issue_made_for_a_repository_unselected_elsewhere_selects_it_under_the_lock() {
    let mut fake = Fake::new("hub-create-unselected");
    let file = fake.dir.path().join("config/hub.json");
    let scanner = || {
        let path = fake.path.clone();
        crate::agents::Scanner::new(move || path.clone())
    };
    fake.hub = HubManager::new(
        Some(file.clone()),
        scanner(),
        crate::memory::Memory::new(scanner()),
        Arc::new(|| {}),
    );

    let listed = |path: &str, selected: bool| MonitoredRepo {
        path: path.to_owned(),
        selected,
        added_at: 1,
    };
    lock(&fake.hub.inner).repos.push(listed(&fake.repo, true));
    fake.answer(
        "create",
        "Creating issue\nhttps://github.com/o/r/issues/9\n",
        "",
        0,
    );
    fake.answer("view", "", "gh: HTTP 502\n", 1);
    let bin = fake.dir.path().join("bin");
    fs::write(bin.join("create.hold"), "").unwrap();
    std::thread::scope(|scope| {
        let made = scope.spawn(|| {
            fake.hub.create_issue(
                &fake.repo,
                &github::NewIssue {
                    title: "Crash",
                    body: "",
                    labels: &[],
                },
                false,
            )
        });

        while !bin.join("create.started").exists() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        // The other window: it unselected the repository, and is in the middle of a change
        // that adds another, holding the lock.
        let other = crate::files::lock(&file.with_extension("lock")).unwrap();
        let save = |repos| {
            save_json_relaxed(
                &file,
                &HubFile {
                    version: HUB_VERSION,
                    repos,
                },
            )
            .unwrap();
        };
        save(vec![listed(&fake.repo, false)]);
        fs::remove_file(bin.join("create.hold")).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        save(vec![listed(&fake.repo, false), listed("/x", true)]);
        drop(other);
        assert_eq!(made.join().unwrap().unwrap().number, 9);
    });

    let saved: HubFile = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        saved.repos,
        [listed(&fake.repo, true), listed("/x", true)],
        "selected again, and the other's addition kept"
    );

    // Found unselected with no lock asked for: nothing is kept or saved yet, to be done
    // again under the lock.
    lock(&fake.hub.inner).repos[0].selected = false;

    let before = fs::read(&file).unwrap();
    let item = lock(&fake.hub.inner).by_path[&fake.repo].items[0].clone();
    let (kept, _) = fake.hub.keep_created(&fake.repo, &item, false, None);
    assert!(matches!(kept, Kept::LockFirst));
    assert!(!lock(&fake.hub.inner).repos[0].selected);
    assert_eq!(fs::read(&file).unwrap(), before);

    // Kept again, it replaces its own earlier copy, and only that: another issue, and a
    // pull request of the same number, stay.
    let mut other = item.clone();
    other.number = 10;

    let mut pr = item.clone();
    pr.kind = WorkKind::PullRequest;
    lock(&fake.hub.inner)
        .by_path
        .get_mut(&fake.repo)
        .unwrap()
        .items
        .extend([other, pr]);
    fake.hub.keep_created(&fake.repo, &item, true, None);
    let mut kept: Vec<(bool, u64)> = lock(&fake.hub.inner).by_path[&fake.repo]
        .items
        .iter()
        .map(|it| (it.kind == WorkKind::PullRequest, it.number))
        .collect();
    kept.sort_unstable();
    assert_eq!(kept, [(false, 9), (false, 10), (true, 9)]);
}

#[test]
fn creating_an_issue_selects_its_repository_and_queues_and_caches_the_issue() {
    let fake = Fake::new("hub-create-issue");
    let new = |title| github::NewIssue {
        title,
        body: "Steps\n\n",
        labels: &[],
    };
    let refused = fake.hub.create_issue(&fake.repo, &new("  "), false);
    assert!(matches!(refused, Err(Error::BadRequest(_))), "{refused:?}");

    let unmonitored = fake.hub.create_issue(&fake.repo, &new("Crash"), false);
    assert!(
        matches!(&unmonitored, Err(Error::BadRequest(m)) if m.contains("not in Hub")),
        "{unmonitored:?}"
    );

    monitor(&fake);

    // `gh issue view` fails: the issue is built from what was submitted.
    fake.answer(
        "create",
        "Creating issue\nhttps://github.com/o/r/issues/7\n",
        "",
        0,
    );
    fake.answer("view", "", "gh: HTTP 502\n", 1);
    {
        // Synced once before, and syncing again now.
        let mut inner = lock(&fake.hub.inner);
        let state = inner.by_path.entry(fake.repo.clone()).or_default();
        state.syncing = true;
        state.has_synced_once = true;
        state.last_synced = Some(5);
    }

    let labels = vec![" bug ".to_owned(), " ".to_owned()];
    let item = fake
        .hub
        .create_issue(
            &fake.repo,
            &github::NewIssue {
                title: "  Crash on open  ",
                body: "Steps\n\n",
                labels: &labels,
            },
            false,
        )
        .unwrap();
    assert_eq!((item.number, item.title.as_str()), (7, "Crash on open"));
    assert_eq!(item.labels, ["bug"]);
    assert!(!item.memories_checked);

    let body = fs::read_to_string(fake.dir.path().join("bin/create.body")).unwrap();
    assert_eq!(body, "Steps", "the body is sent trimmed at its end");
    {
        let inner = lock(&fake.hub.inner);
        assert!(
            inner.repos[0].selected,
            "the repository is selected to show it"
        );

        let state = &inner.by_path[&fake.repo];
        assert_eq!(state.items.len(), 1);
        assert_eq!(
            state.pending_created.len(),
            1,
            "kept until a full fetch lists it, so a sync's older list does not drop it"
        );
    }
    assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 7).is_some());

    let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
    assert_eq!(cached.items.len(), 1);

    // Created again under the same number, it replaces the first rather than doubling.
    fake.hub
        .create_issue(&fake.repo, &new("Crash"), false)
        .unwrap();
    assert_eq!(lock(&fake.hub.inner).by_path[&fake.repo].items.len(), 1);
    assert_eq!(
        lock(&fake.hub.inner).by_path[&fake.repo]
            .pending_created
            .len(),
        1,
        "kept once"
    );

    // Until `gh` lists it, it is no part of the list `gh` gave.
    let inner = lock(&fake.hub.inner);
    let state = &inner.by_path[&fake.repo];
    assert!(state.items[0].created_here && state.pending_created[0].0.created_here);
    drop(inner);

    let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
    assert!(cached.items[0].created_here, "kept across a restart");

    fake.answer("create", "done\n", "", 0);
    let no_url = fake.hub.create_issue(&fake.repo, &new("Crash"), false);
    assert!(matches!(no_url, Err(Error::GitHub { .. })), "{no_url:?}");
}

/// An issue made in a repository never synced (its first sync failed, say) does not make
/// it look synced: its next sync stays due, and no cache claims a snapshot of one issue.
#[test]
fn an_issue_made_in_a_repository_never_synced_leaves_it_unsynced() {
    let fake = Fake::new("hub-create-unsynced");
    monitor(&fake);
    fake.answer(
        "create",
        "Creating issue\nhttps://github.com/o/r/issues/4\n",
        "",
        0,
    );
    fake.answer("view", "", "gh: HTTP 502\n", 1);

    let new = github::NewIssue {
        title: "Crash",
        body: "",
        labels: &[],
    };
    assert_eq!(
        fake.hub
            .create_issue(&fake.repo, &new, false)
            .unwrap()
            .number,
        4
    );

    let inner = lock(&fake.hub.inner);
    let state = &inner.by_path[&fake.repo];
    assert_eq!(state.last_synced, None);
    assert!(state.is_due(now_secs(), 3600), "still due");
    drop(inner);
    assert!(load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).is_none());
    assert!(
        fake.hub.find_item(&fake.repo, WorkKind::Issue, 4).is_some(),
        "shown"
    );
}

/// Syncs started by separate calls share the four slots: a fifth waits for one to end.
#[test]
fn at_most_four_syncs_run_at_once_however_they_were_started() {
    let slots = Arc::new(SyncSlots::default());
    let held: Vec<_> = (0..MAX_CONCURRENT_SYNCS).map(|_| slots.take()).collect();
    let (started, waited) = std::sync::mpsc::channel();
    let fifth = {
        let slots = Arc::clone(&slots);
        std::thread::spawn(move || {
            let _slot = slots.take();
            started.send(()).unwrap();
        })
    };

    assert!(
        waited
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_err(),
        "the fifth waits"
    );
    drop(held);
    waited
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("a slot freed lets it run");
    fifth.join().unwrap();
    assert_eq!(*lock(&slots.taken), 0, "every slot given back");
}

/// Waits until `fake`'s repository is synced, no sync is under way, and the sync's cache is
/// written: a sync marks itself done before it writes the cache, under `cache_writes`, which
/// it holds from before the mark, so taking that lock once waits for the write.
fn synced(fake: &Fake) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        let done = lock(&fake.hub.inner)
            .by_path
            .get(&fake.repo)
            .is_some_and(|s| !s.syncing && s.has_synced_once);
        if done {
            drop(lock(&fake.hub.cache_writes));
            return;
        }

        assert!(std::time::Instant::now() < deadline, "{:?}", fake.calls());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn a_repository_added_again_shows_its_last_snapshot_and_makes_no_events_for_the_gap() {
    let fake = Fake::new("hub-added-again");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
    synced(&fake);
    fake.hub.remove_repo(&fake.repo);

    // Weeks later: #1 closed, #2 opened. Added again, the old snapshot shows at once.
    fake.answer("issues", &issues(&[2]), "", 0);
    fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
    synced(&fake);
    assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 2).is_some());
    assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 1).is_none());
    assert!(
        fake.events.try_recv().is_err(),
        "a first sync raises no events"
    );
}

/// Points the fake's repository's `origin` at `url`.
fn set_origin(fake: &Fake, url: &str) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(&fake.repo)
        .args(["remote", "add", "origin", url])
        .status()
        .unwrap();
    assert!(status.success());
}

fn listed(fake: &Fake) -> Option<bool> {
    let canonical = canonical_or_raw(&fake.repo);
    lock(&fake.hub.inner)
        .repos
        .iter()
        .find(|r| r.path == canonical)
        .map(|r| r.selected)
}

/// Opening a project the Hub does not list lists it, selected, and tells the page; its first
/// sync, from the snapshot it had before it was removed, raises no events for the gap.
/// Opened again, it costs nothing, and one the engineer unselected stays unselected.
#[test]
fn a_project_opened_is_listed_selected_and_its_first_sync_makes_no_events() {
    let fake = Fake::new("hub-watch-opened");
    set_origin(&fake, "git@github.com:o/r.git");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
    synced(&fake);
    fake.hub.remove_repo(&fake.repo);
    assert_eq!(listed(&fake), None);

    // Weeks later: #1 closed, #2 opened.
    age_cached_fetch(&fake, 1);
    fake.answer("issues", &issues(&[2]), "", 0);
    let told = fake.told.load(std::sync::atomic::Ordering::SeqCst);
    let repo = Arc::new(Repo::open(Path::new(&fake.repo)).unwrap());
    assert!(fake.hub.watch_opened(&repo), "listed now");
    assert_eq!(listed(&fake), Some(true));
    assert!(fake.told.load(std::sync::atomic::Ordering::SeqCst) > told);
    assert!(
        fake.hub.find_item(&fake.repo, WorkKind::Issue, 1).is_some(),
        "its cached items show at once"
    );

    let calls = fake.calls().len();
    let first = fake.sync(false);
    assert_eq!(first.error, None);
    assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 2).is_some());
    assert!(
        fake.events.try_recv().is_err(),
        "a first sync raises no events"
    );
    assert!(fake.calls().len() > calls);

    let calls = fake.calls().len();

    assert!(!fake.hub.watch_opened(&repo), "listed already");
    fake.hub.set_selected(&fake.repo, false);
    assert!(!fake.hub.watch_opened(&repo));
    assert_eq!(listed(&fake), Some(false), "unselected stays unselected");
    assert_eq!(fake.calls().len(), calls, "no fetch for one listed already");
}

/// A project whose `origin` is not on GitHub, or that has none, is not listed when opened:
/// every sync of it would fail.
#[test]
fn a_project_opened_that_the_hub_cannot_sync_is_not_listed() {
    let none = Fake::new("hub-watch-no-origin");
    let repo = || Arc::new(Repo::open(Path::new(&none.repo)).unwrap());
    assert!(!none.hub.watch_opened(&repo()));
    assert_eq!(listed(&none), None);
    set_origin(&none, "https://gitlab.com/o/r.git");
    assert!(!none.hub.watch_opened(&repo()));
    assert_eq!(listed(&none), None);
    assert!(none.calls().is_empty(), "{:?}", none.calls());
}

/// Not selected, a repository is synced only by Sync all: what changed meanwhile is no
/// news, whether found then or by the first sync once it is selected again.
#[test]
fn a_repository_not_selected_raises_no_events_for_what_changed_meanwhile() {
    let fake = Fake::new("hub-unselected");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
    synced(&fake);
    fake.hub.set_selected(&fake.repo, false);
    let quiet = |numbers: &[u64], why: &str| {
        fake.answer("issues", &issues(numbers), "", 0);
        assert_eq!(fake.sync(true).items.len(), numbers.len());
        assert!(fake.events.try_recv().is_err(), "{why}");
    };
    quiet(&[1, 2], "synced while not selected");
    fake.hub.set_selected(&fake.repo, true);
    quiet(&[1, 2, 3], "the first sync once selected again");

    // Watched since: news again.
    fake.answer("issues", &issues(&[1, 2, 3, 4]), "", 0);
    fake.sync(true);
    let events = fake
        .events
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].number, 4);
}

/// Unselected and selected again, a repository whose next sync finds GitHub unchanged (a
/// 304) is watched from then on: what changes after that sync is news.
#[test]
fn a_repository_selected_again_is_watched_once_a_sync_finds_nothing_changed() {
    let fake = Fake::new("hub-reselected-304");
    fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"1\"\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
    synced(&fake);

    // A full fetch that leaves an etag to ask with.
    assert_eq!(fake.sync(true).events_etag.as_deref(), Some("W/\"1\""));
    fake.hub.set_selected(&fake.repo, false);
    fake.hub.set_selected(&fake.repo, true);

    fake.answer("api", "HTTP/2.0 304 Not Modified\n\n", "gh: HTTP 304\n", 1);
    let lists = || {
        fake.calls()
            .iter()
            .filter(|call| call.starts_with("issue list"))
            .count()
    };
    let before = lists();

    fake.sync(false);
    assert_eq!(lists(), before, "the 304 skipped the lists");
    assert!(fake.events.try_recv().is_err());

    fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"2\"\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1, 2]), "", 0);
    fake.sync(false);
    let events = fake
        .events
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].number, 2);
}

/// Selecting a repository that is selected already, alone or with every other, leaves it
/// watched: its next sync still raises events.
#[test]
fn selecting_a_selected_repository_again_keeps_its_events() {
    let fake = Fake::new("hub-selected-again");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
    synced(&fake);
    for (number, all) in [(2, false), (3, true)] {
        if all {
            fake.hub.set_all_selected(true);
        } else {
            fake.hub.set_selected(&fake.repo, true);
        }

        let numbers: Vec<u64> = (1..=number).collect();
        fake.answer("issues", &issues(&numbers), "", 0);
        fake.sync(true);
        let events = fake
            .events
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].number, number);
    }
}

/// Another window listed the repository a moment ago; its cache is weeks older. Added here,
/// the cache is shown, but the first sync is a first: no events for the gap.
#[test]
fn a_repository_another_window_just_listed_trusts_no_cache_from_before() {
    let fake = Fake::new("hub-listed-elsewhere");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", &issues(&[2]), "", 0);
    fake.answer("prs", "[]", "", 0);
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let key = canonical_or_raw(&fake.repo);
    let old = evaluate_issue(
        &key,
        "r",
        serde_json::from_value(serde_json::json!({
            "number": 1,
            "title": "Issue 1",
            "url": "https://github.com/o/r/issues/1",
        }))
        .unwrap(),
        Vec::new(),
        &[],
    );
    save_repo_cache(&repo, 50, &[old], SyncMarks::default());

    // As `reread` finds it, written by the other window.
    lock(&fake.hub.inner).repos.push(MonitoredRepo {
        path: key,
        selected: true,
        added_at: now_secs(),
    });

    fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
    synced(&fake);
    assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 2).is_some());
    assert!(
        fake.events.try_recv().is_err(),
        "a first sync raises no events"
    );
}

/// Another window listed the repository and synced it since: its cache counts, and the
/// first sync here raises events for what changed after it.
#[test]
fn a_repository_another_window_listed_and_synced_trusts_that_cache() {
    let fake = Fake::new("hub-synced-elsewhere");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", &issues(&[2]), "", 0);
    fake.answer("prs", "[]", "", 0);
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let key = canonical_or_raw(&fake.repo);
    let old = evaluate_issue(
        &key,
        "r",
        serde_json::from_value(serde_json::json!({
            "number": 1,
            "title": "Issue 1",
            "url": "https://github.com/o/r/issues/1",
        }))
        .unwrap(),
        Vec::new(),
        &[],
    );
    save_repo_cache(&repo, now_secs(), &[old], SyncMarks::default());
    lock(&fake.hub.inner).repos.push(MonitoredRepo {
        path: key,
        selected: true,
        added_at: 100,
    });

    fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
    synced(&fake);
    assert!(
        // A sync is shown done before its events reach the listener.
        fake.events
            .recv_timeout(std::time::Duration::from_secs(20))
            .is_ok(),
        "#1 closed and #2 opened since that sync"
    );
}

/// At a start, a repository's cache from before it was last added is shown, but not
/// counted as synced: its first sync raises no events for all that changed since. One from
/// after it is.
#[test]
fn a_start_trusts_a_cache_only_from_after_its_repository_was_added() {
    let fake = Fake::new("hub-start-old-cache");
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let key = canonical_or_raw(&fake.repo);
    let file = fake.dir.path().join("hub.json");
    let start = |synced_at: u64| {
        save_repo_cache(&repo, synced_at, &[], SyncMarks::default());
        save_json_relaxed(
            &file,
            &HubFile {
                version: HUB_VERSION,
                repos: vec![MonitoredRepo {
                    path: key.clone(),
                    selected: true,
                    added_at: 100,
                }],
            },
        )
        .unwrap();

        let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
        let hub = HubManager::new(
            Some(file.clone()),
            scanner(),
            crate::memory::Memory::new(scanner()),
            Arc::new(|| {}),
        );
        let inner = lock(&hub.inner);
        let state = &inner.by_path[&key];

        (state.has_synced_once, state.last_synced)
    };
    assert_eq!(start(50), (false, Some(50)), "taken before the add");
    assert_eq!(start(100), (true, Some(100)), "taken after it");
}

/// Sync all syncs every monitored repository, a selected one or not, now.
#[test]
fn sync_all_syncs_every_monitored_repository() {
    let fake = Fake::new("hub-sync-all");
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    monitor(&fake);
    assert!(!lock(&fake.hub.inner).repos[0].selected);
    fake.hub.sync_all(false);
    synced(&fake);
    assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 1).is_some());
}

#[test]
fn one_repository_s_sync_runs_on_a_thread_of_its_own_and_ends() {
    let fake = Fake::new("hub-sync-one");
    fake.hub.sync_repo(&fake.repo, false);
    assert!(
        !lock(&fake.hub.inner).by_path.contains_key(&fake.repo),
        "a repository not monitored is not synced"
    );
    monitor(&fake);
    fake.hub.sync_repo(&fake.repo, false);

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    let state = loop {
        {
            let inner = lock(&fake.hub.inner);
            let state = &inner.by_path[&fake.repo];
            if !state.syncing {
                break (state.last_synced, state.error.clone());
            }
        }
        assert!(std::time::Instant::now() < deadline, "the sync never ended");
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(state.0.is_some() || state.1.is_some(), "it ran: {state:?}");
    assert!(!fake.calls().is_empty(), "gh was asked");
}

/// The one under way may have read GitHub before the change that asks: an approval just posted
/// would wait a whole interval to be read.
#[test]
fn a_sync_asked_for_while_one_reads_github_follows_it_at_once() {
    let fake = synced_fake("hub-sync-asked-again");
    monitor(&fake);
    let lists = count_calls(&fake, "issue list");

    let bin = fake.dir.path().join("bin");
    fs::write(bin.join("issues.hold"), "").unwrap();
    fake.hub.sync_repo(&fake.repo, false);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let until = |lists: usize| {
        while count_calls(&fake, "issue list") < lists {
            assert!(std::time::Instant::now() < deadline, "{:?}", fake.calls());
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    until(lists + 1);

    // However often it is asked meanwhile, one follows.
    fake.hub.sync_repo(&fake.repo, false);
    fake.hub.sync_repo(&fake.repo, false);
    assert_eq!(count_calls(&fake, "issue list"), lists + 1);
    fs::remove_file(bin.join("issues.hold")).unwrap();

    until(lists + 2);
    wait_idle(&fake);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(count_calls(&fake, "issue list"), lists + 2);
}

#[test]
fn an_item_missing_past_the_end_of_a_full_list_may_still_be_open() {
    let hub = super::tests::test_manager();
    let issue = |number: u64, created: &str| {
        let mut item = evaluate_issue(
            "/r",
            "r",
            super::tests::sample_issue(number, "t", &[]),
            Vec::new(),
            &[],
        );
        item.created_at = created.to_owned();
        item
    };
    let full: Vec<HubItem> = (0..=github::LIST_LIMIT as u64)
        .map(|n| issue(n + 1, &format!("2026-12-{:02}", n % 28 + 2)))
        .collect();
    hub.seed_snapshot("/r", full);
    assert!(
        hub.may_be_past_the_end("/r", &issue(500, "2026-12-01")),
        "older than the oldest"
    );
    assert!(
        !hub.may_be_past_the_end("/r", &issue(501, "2026-12-30")),
        "newer: it is gone"
    );
    assert!(!hub.may_be_past_the_end("/elsewhere", &issue(500, "2026-12-01")));
    hub.seed_snapshot("/r", vec![issue(1, "2026-12-05")]);
    assert!(
        !hub.may_be_past_the_end("/r", &issue(500, "2026-12-01")),
        "not a full list"
    );
}

/// A cache a newer Postil wrote is not written over.
#[test]
fn a_newer_postil_s_repository_cache_is_left_alone() {
    let fake = Fake::new("hub-cache-newer");
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let newer = format!(r#"{{"version": {}, "later": true}}"#, CACHE_VERSION + 1);

    fs::create_dir_all(cache_path(&repo).parent().unwrap()).unwrap();
    fs::write(cache_path(&repo), &newer).unwrap();
    assert!(load_repo_cache(&repo).is_none());
    save_repo_cache(&repo, 1, &[], SyncMarks::default());
    assert_eq!(fs::read_to_string(cache_path(&repo)).unwrap(), newer);
}

/// A cache an older Postil wrote (version 2 kept fields since dropped) is let go: the Hub
/// starts with no snapshot for it, and the next save replaces it.
#[test]
fn an_older_postil_s_repository_cache_is_let_go() {
    let fake = Fake::new("hub-cache-older");
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let older = r#"{"version": 2, "syncedAt": 1, "items": []}"#;

    fs::create_dir_all(cache_path(&repo).parent().unwrap()).unwrap();
    fs::write(cache_path(&repo), older).unwrap();
    assert!(load_repo_cache(&repo).is_none());
    save_repo_cache(&repo, 9, &[], SyncMarks::default());

    let saved = load_repo_cache(&repo).unwrap();
    assert_eq!((saved.version, saved.synced_at), (CACHE_VERSION, 9));
}

#[test]
fn evaluating_an_item_scores_it_again_and_caches_it() {
    let fake = Fake::new("hub-evaluate");
    let missing = fake
        .hub
        .evaluate_item(&fake.repo, WorkKind::Issue, 3, false);
    assert!(matches!(missing, Err(Error::BadRequest(_))), "{missing:?}");

    let issue = github::GhIssue {
        number: 3,
        title: "Security: token leaks in logs".to_owned(),
        body: String::new(),
        url: "https://github.com/o/r/issues/3".to_owned(),
        labels: vec!["security".to_owned()],
        assignees: Vec::new(),
        author: String::new(),
        created_at: String::new(),
        updated_at: "2026-12-01T00:00:00Z".to_owned(),
    };
    let mut seeded = evaluate_issue(&fake.repo, "r", issue, Vec::new(), &[]);
    let fresh_score = seeded.priority_score;

    seeded.priority_score = 0;
    fake.hub.seed_snapshot(&fake.repo, vec![seeded]);

    let evaluated = fake
        .hub
        .evaluate_item(&fake.repo, WorkKind::Issue, 3, false)
        .unwrap();
    assert_eq!(evaluated.priority_score, fresh_score);
    assert!(
        evaluated.priority_score > 50,
        "a security issue ranks high: {evaluated:?}"
    );
    assert!(!evaluated.memories_checked);

    // Asked to use team memory that is not set up (no hippius-mem here): not checked.
    let asked = fake
        .hub
        .evaluate_item(&fake.repo, WorkKind::Issue, 3, true)
        .unwrap();
    assert!(!asked.memories_checked, "{asked:?}");
    assert_eq!(
        fake.hub
            .find_item(&fake.repo, WorkKind::Issue, 3)
            .unwrap()
            .priority_score,
        fresh_score
    );

    let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
    assert_eq!(cached.items[0].priority_score, fresh_score);

    // The item unchanged since, it takes what this evaluation found: with team memory off,
    // none, in place of what an earlier recall found.
    let mut remembered = fake.hub.find_item(&fake.repo, WorkKind::Issue, 3).unwrap();
    remembered.memories = vec![HubMemoryHit {
        id: "mem_01K9".to_owned(),
        summary: "Tokens are redacted at the logger".to_owned(),
        kind: None,
    }];
    fake.hub.seed_snapshot(&fake.repo, vec![remembered]);
    let evaluated = fake
        .hub
        .evaluate_item(&fake.repo, WorkKind::Issue, 3, false)
        .unwrap();
    assert!(evaluated.memories.is_empty(), "{evaluated:?}");

    let stored = fake.hub.find_item(&fake.repo, WorkKind::Issue, 3).unwrap();
    assert!(stored.memories.is_empty(), "{stored:?}");
}

/// A repository never synced is not made to look synced by what is stored on its items:
/// no cache is written, which a restart would read as a whole snapshot of them.
#[test]
fn a_repository_never_synced_writes_no_cache_when_an_item_is_scored_or_its_log_stored() {
    let fake = Fake::new("hub-unsynced-cache");
    let pr = evaluate_pr(
        &fake.repo,
        "r",
        serde_json::from_str(
            r#"{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","headOid":"aaa","updatedAt":"2026-12-01T00:00:00Z"}"#,
        )
        .unwrap(),
        Vec::new(),
        &[],
    );
    fake.hub.seed_snapshot(&fake.repo, vec![pr]);
    let key = canonical_or_raw(&fake.repo);
    lock(&fake.hub.inner)
        .by_path
        .get_mut(&key)
        .unwrap()
        .last_synced = None;

    let repo = Repo::open(Path::new(&fake.repo)).unwrap();

    fake.hub
        .set_ci_failure_excerpt(&fake.repo, 5, "aaa", "error: boom".to_owned());
    fake.hub
        .evaluate_item(&fake.repo, WorkKind::PullRequest, 5, false)
        .unwrap();
    assert!(
        !cache_path(&repo).exists(),
        "no cache for a repository never synced"
    );

    // Kept in memory all the same, and the log with it.
    let item = fake
        .hub
        .find_item(&fake.repo, WorkKind::PullRequest, 5)
        .unwrap();
    assert_eq!(item.ci_failure_excerpt.as_deref(), Some("error: boom"));
}

/// A handle cached for a repository whose `.git` went (the folder kept) is let go and the
/// repository opened again, without the lookup waiting on a lock it holds itself.
#[test]
fn a_cached_repository_whose_git_folder_went_is_let_go_without_a_deadlock() {
    let fake = Fake::new("hub-cached-gone");
    fake.hub.seed_snapshot(&fake.repo, Vec::new());
    let key = canonical_or_raw(&fake.repo);
    assert!(fake.hub.cached_repo(&key).is_some());
    fs::rename(
        Path::new(&key).join(".git"),
        fake.dir.path().join("git-moved"),
    )
    .unwrap();

    let hub = fake.hub.clone();
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || done.send(hub.cached_repo(&key).is_none()).unwrap());
    assert_eq!(
        finished.recv_timeout(std::time::Duration::from_secs(10)),
        Ok(true),
        "the lookup ended, and found no repository"
    );
}

#[test]
fn a_cache_from_before_settled_checks_is_let_go_and_replaced() {
    let fake = Fake::new("hub-cache-v1");
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    fs::create_dir_all(repo.postil_dir()).unwrap();
    fs::write(
        cache_path(&repo),
        r#"{"version":1,"syncedAt":1,"items":[]}"#,
    )
    .unwrap();
    assert!(load_repo_cache(&repo).is_none());
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    fake.sync(true);
    assert_eq!(load_repo_cache(&repo).unwrap().version, CACHE_VERSION);
}

#[test]
fn a_sync_keeps_each_item_s_memories_and_a_failed_recall_leaves_them_unchecked() {
    // `hippius-mem` is ready; each recall logs its query and answers one pointer, unless
    // `fail` is there.
    let fake = Fake::with_memory(
        "hub-sync-memory",
        Some(
            r#"dir=$(dirname "$0")
case "$1" in
doctor) exit 0 ;;
recall)
  for arg in "$@"; do last=$arg; done
  echo "$last" >> "$dir/recalls"
  [ -f "$dir/fail" ] && exit 1
  echo '{"pointers":[{"id":"mem_01J00000000000000000000001","summary":"Retry on 429","type":"gotcha"}]}' ;;
*) exit 9 ;;
esac"#,
        ),
    );
    let bin = fake.dir.path().join("bin");
    let recalls = || {
        fs::read_to_string(bin.join("recalls"))
            .unwrap_or_default()
            .lines()
            .count()
    };

    fake.answer("issues", &issues(&[1, 2]), "", 0);
    fake.answer("prs", "[]", "", 0);

    fs::write(bin.join("fail"), "").unwrap();

    let state = fake.sync_using(true, true);
    assert_eq!(state.error, None);
    assert_eq!(state.items.len(), 2);
    assert!(
        state
            .items
            .iter()
            .all(|item| !item.memories_checked && item.memories.is_empty()),
        "{:?}",
        state.items
    );
    assert!(recalls() >= 1, "a recall was made");

    fs::remove_file(bin.join("fail")).unwrap();

    let before = recalls();
    let state = fake.sync_using(true, true);

    assert_eq!(
        recalls() - before,
        2,
        "each unchecked item is asked about again"
    );
    for item in &state.items {
        assert!(item.memories_checked, "{item:?}");
        assert_eq!(item.memories.len(), 1, "{item:?}");
        assert_eq!(item.memories[0].summary, "Retry on 429");
    }

    // Checked and unchanged: not asked again.
    let before = recalls();
    let state = fake.sync_using(true, true);

    assert_eq!(recalls(), before);
    assert!(state.items.iter().all(|item| item.memories.len() == 1));
}

#[test]
fn a_pull_request_marked_ready_is_drawn_ready_by_its_url_or_number_and_cached() {
    let fake = Fake::new("hub-mark-ready");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", "[]", "", 0);
    fake.answer(
        "prs",
        r#"[{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","isDraft":true,"updatedAt":"2026-12-01T00:00:00Z"},{"number":6,"title":"Add","url":"https://github.com/o/r/pull/6","isDraft":true,"updatedAt":"2026-12-01T00:00:00Z"}]"#,
        "",
        0,
    );
    fake.sync(true);
    let draft = |number| {
        fake.hub
            .find_item(&fake.repo, WorkKind::PullRequest, number)
            .unwrap()
            .is_draft
    };
    assert!(draft(5) && draft(6));

    // Only the one named, by number, though an earlier draft is listed first.
    fake.hub.mark_ready(&fake.repo, "6");
    assert!(draft(5) && !draft(6));
    fake.hub
        .mark_ready(&fake.repo, "https://github.com/o/r/pull/5");
    assert!(!draft(5));

    let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
    assert!(cached.items.iter().all(|item| !item.is_draft));
}

#[test]
fn a_ci_failure_excerpt_is_kept_for_its_head_and_dropped_for_a_new_push() {
    let fake = Fake::new("hub-ci-excerpt");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", "[]", "", 0);

    let prs = |head: &str| {
        format!(
            r#"[{{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","headRefOid":"{head}","updatedAt":"2026-12-01T00:00:00Z"}}]"#
        )
    };
    fake.answer("prs", &prs("aaa"), "", 0);
    fake.sync(true);
    let excerpt = |fake: &Fake| {
        fake.hub
            .find_item(&fake.repo, WorkKind::PullRequest, 5)
            .unwrap()
            .ci_failure_excerpt
    };

    // Only for the head it was fetched for.
    fake.hub
        .set_ci_failure_excerpt(&fake.repo, 5, "bbb", "stale".to_owned());
    assert_eq!(excerpt(&fake), None);
    fake.hub
        .set_ci_failure_excerpt(&fake.repo, 5, "aaa", "error: boom".to_owned());
    assert_eq!(excerpt(&fake).as_deref(), Some("error: boom"));

    let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
    assert_eq!(
        cached.items[0].ci_failure_excerpt.as_deref(),
        Some("error: boom")
    );

    fake.sync(true);
    assert_eq!(excerpt(&fake).as_deref(), Some("error: boom"), "same head");
    fake.answer("prs", &prs("ccc"), "", 0);
    fake.sync(true);
    assert_eq!(excerpt(&fake), None, "a new push is a new CI run");
}

#[test]
fn a_re_evaluation_that_ended_while_a_sync_fetched_survives_the_sync() {
    let hit = HubMemoryHit {
        id: "mem_01K9".to_owned(),
        summary: "Slots lock order invariant".to_owned(),
        kind: Some("decision".to_owned()),
    };

    let item = |updated: &str, memories: Vec<HubMemoryHit>, checked: bool| {
        let mut item = evaluate_issue(
            "/r",
            "r",
            serde_json::from_value(serde_json::json!({
                "number": 7,
                "title": "Crash on save",
                "url": "https://github.com/o/r/issues/7",
                "updatedAt": updated,
            }))
            .unwrap(),
            memories,
            &[],
        );
        item.memories_checked = checked;
        item
    };
    let evaluated = item("t1", vec![hit.clone()], true);

    // The sync copied the memories the item had when it began: none.
    let mut fetched = vec![item("t1", Vec::new(), true)];
    carry_sync_state(std::slice::from_ref(&evaluated), &mut fetched, true);
    assert_eq!(fetched[0].memories, std::slice::from_ref(&hit));
    assert_eq!(fetched[0].priority_reason, evaluated.priority_reason);

    // Skipped by the cold-sync recall cap (`memories_checked = false`), still carries when
    // team memory is enabled.
    let mut uncapped = vec![item("t1", Vec::new(), false)];
    carry_sync_state(std::slice::from_ref(&evaluated), &mut uncapped, true);
    assert_eq!(uncapped[0].memories, [hit]);
    assert!(uncapped[0].memories_checked);

    // Changed since: the sync's own score, recalled for the new content.
    let mut changed = vec![item("t2", Vec::new(), true)];
    carry_sync_state(std::slice::from_ref(&evaluated), &mut changed, true);
    assert_eq!(changed[0].memories, []);

    // Team memory turned off: the sync's items keep no memories.
    let mut off = vec![item("t1", Vec::new(), false)];
    carry_sync_state(&[evaluated], &mut off, false);
    assert_eq!(off[0].memories, []);
}

/// A pull request's CI that failed, or its base that moved, leaves its revision as it was:
/// the memories are carried, but the score is the new state's.
#[test]
fn a_carried_evaluation_scores_a_pull_request_s_new_checks() {
    let hit = HubMemoryHit {
        id: "mem_01K9".to_owned(),
        summary: "Slots lock order invariant".to_owned(),
        kind: None,
    };

    let pr = |checks: &str, mergeable: &str, memories: Vec<HubMemoryHit>| {
        let mut item = evaluate_pr(
            "/r",
            "r",
            serde_json::from_value(serde_json::json!({
                "number": 8,
                "title": "Tidy slots",
                "url": "https://github.com/o/r/pull/8",
                "updatedAt": "t1",
                "headOid": "abc",
                "checksState": checks,
                "mergeable": mergeable,
            }))
            .unwrap(),
            memories,
            &[],
        );
        item.memories_checked = true;
        item
    };
    let evaluated = pr("pending", "MERGEABLE", vec![hit.clone()]);
    let mut fetched = vec![pr("failing", "CONFLICTING", Vec::new())];
    assert_eq!(fetched[0].revision, evaluated.revision);
    carry_sync_state(std::slice::from_ref(&evaluated), &mut fetched, true);
    assert_eq!(fetched[0].memories, std::slice::from_ref(&hit));

    let scored = pr("failing", "CONFLICTING", vec![hit]);
    assert_eq!(fetched[0].priority_score, scored.priority_score);
    assert_eq!(fetched[0].priority_reason, scored.priority_reason);
    assert!(
        fetched[0].priority_reason.contains("CI failing"),
        "{}",
        fetched[0].priority_reason
    );
    assert!(fetched[0].priority_score > evaluated.priority_score);
}

#[test]
fn an_excerpt_stored_while_a_sync_fetched_survives_the_sync() {
    let item = |head: &str, excerpt: Option<&str>| {
        let mut item = evaluate_pr(
            "/r",
            "r",
            serde_json::from_value(serde_json::json!({
                "number": 5,
                "title": "Fix",
                "url": "https://github.com/o/r/pull/5",
                "headOid": head,
            }))
            .unwrap(),
            Vec::new(),
            &[],
        );
        item.ci_failure_excerpt = excerpt.map(str::to_owned);
        item
    };
    let mut fetched = vec![item("aaa", None)];
    carry_sync_state(&[item("aaa", Some("boom"))], &mut fetched, false);
    assert_eq!(fetched[0].ci_failure_excerpt.as_deref(), Some("boom"));

    let mut pushed = vec![item("bbb", None)];
    carry_sync_state(&[item("aaa", Some("boom"))], &mut pushed, false);
    assert_eq!(pushed[0].ci_failure_excerpt, None);

    // One the fetched item already has is its own, and newer.
    let mut own = vec![item("aaa", Some("fresh"))];
    carry_sync_state(&[item("aaa", Some("boom"))], &mut own, false);
    assert_eq!(own[0].ci_failure_excerpt.as_deref(), Some("fresh"));
}

#[test]
fn carry_sync_state_preserves_background_ai_issue_evaluation_across_syncs() {
    let mut prev = evaluate_issue(
        "/tmp/r",
        "postil",
        crate::github::GhIssue {
            number: 12,
            title: "Old bug".to_owned(),
            body: "Details".to_owned(),
            url: "https://github.com/o/r/issues/12".to_owned(),
            labels: vec!["bug".to_owned()],
            assignees: Vec::new(),
            author: "alice".to_owned(),
            created_at: "2026-11-01T00:00:00Z".to_owned(),
            updated_at: "2026-11-01T00:00:00Z".to_owned(),
        },
        Vec::new(),
        &[],
    );
    prev.apply_ai_evaluation(crate::hub::IssueEvaluation {
        evaluated_at: 999,
        repo_head: Some("abc".to_owned()),
        issue_revision: "2026-11-01T00:00:00Z".to_owned(),
        agent: "Claude · haiku".to_owned(),
        relevance: crate::hub::IssueRelevance::PossiblyFixed,
        summary: "Already fixed in commit abc".to_owned(),
        considerations: vec!["Check test coverage".to_owned()],
        priority: Priority::P3,
        priority_score: 12,
        priority_reason: "Likely already fixed".to_owned(),
        recommended_lane: crate::lane::Lane::Easy,
        lane_reason: "Only close check needed".to_owned(),
        duplicate_of: None,
    });

    let mut fetched = vec![evaluate_issue(
        "/tmp/r",
        "postil",
        crate::github::GhIssue {
            number: 12,
            title: "Old bug".to_owned(),
            body: "Details".to_owned(),
            url: "https://github.com/o/r/issues/12".to_owned(),
            labels: vec!["bug".to_owned()],
            assignees: Vec::new(),
            author: "alice".to_owned(),
            created_at: "2026-11-01T00:00:00Z".to_owned(),
            updated_at: "2026-11-01T00:00:00Z".to_owned(),
        },
        Vec::new(),
        &[],
    )];
    carry_sync_state(&[prev], &mut fetched, false);
    assert_eq!(fetched[0].priority, Priority::P3);
    assert_eq!(fetched[0].priority_score, 12);
    assert_eq!(
        fetched[0].ai_evaluation.as_ref().map(|e| e.relevance),
        Some(crate::hub::IssueRelevance::PossiblyFixed)
    );
}

#[test]
fn a_failing_run_s_log_tail_is_fetched_once_and_kept_for_its_head() {
    let fake = Fake::new("hub-ci-fetch");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", "[]", "", 0);
    fake.answer(
        "prs",
        r#"[{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","headRefOid":"aaa","updatedAt":"2026-12-01T00:00:00Z"}]"#,
        "",
        0,
    );
    fake.sync(true);
    let path = fake.path.clone();
    let agents = crate::agents::Scanner::new(move || path.clone());
    let check = |conclusion: &str, url: &str| GhCheck {
        name: "test".to_owned(),
        status: "COMPLETED".to_owned(),
        conclusion: conclusion.to_owned(),
        details_url: url.to_owned(),
        workflow_name: "test".to_owned(),
    };

    let mut item = fake
        .hub
        .find_item(&fake.repo, WorkKind::PullRequest, 5)
        .unwrap();

    let runs = |fake: &Fake| {
        fake.calls()
            .iter()
            .filter(|call| call.starts_with("run view"))
            .count()
    };

    // A passing check, and a failing one that is not an Actions run: nothing to fetch.
    item.checks = vec![
        check("SUCCESS", "https://github.com/o/r/actions/runs/1/job/2"),
        check("FAILURE", "https://ci.example.com/build/9"),
    ];
    assert_eq!(
        crate::autopilot::fetch_ci_failure_excerpt_sync(&agents, &fake.hub, &item),
        None
    );
    assert_eq!(runs(&fake), 0);

    // A log of blank lines only says nothing, and is not kept.
    item.checks.push(check(
        "FAILURE",
        "https://github.com/o/r/actions/runs/42/job/7",
    ));
    fake.answer("runlog", "\n  \n", "", 0);
    assert_eq!(
        crate::autopilot::fetch_ci_failure_excerpt_sync(&agents, &fake.hub, &item),
        None
    );

    // Nor is anything when `gh` fails.
    fake.answer("runlog", "", "HTTP 404", 1);
    assert_eq!(
        crate::autopilot::fetch_ci_failure_excerpt_sync(&agents, &fake.hub, &item),
        None
    );

    fake.answer("runlog", "build\n\nerror: boom\n", "", 0);
    assert_eq!(
        crate::autopilot::fetch_ci_failure_excerpt_sync(&agents, &fake.hub, &item).as_deref(),
        Some("build\n\nerror: boom")
    );
    assert!(
        fake.calls()
            .contains(&"run view 42 --log-failed".to_owned()),
        "{:?}",
        fake.calls()
    );
    assert_eq!(runs(&fake), 3);

    // The item passed in is the one from before the fetch: the Hub's copy answers.
    assert_eq!(
        crate::autopilot::fetch_ci_failure_excerpt_sync(&agents, &fake.hub, &item).as_deref(),
        Some("build\n\nerror: boom")
    );
    assert_eq!(runs(&fake), 3, "kept, not fetched again");
}

#[test]
fn a_pr_whose_ci_turned_red_has_its_log_fetched_in_the_background() {
    let fake = Fake::new("hub-ci-prefetch");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", "[]", "", 0);
    fake.answer(
        "prs",
        r#"[{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","headRefOid":"aaa","updatedAt":"2026-12-01T00:00:00Z"}]"#,
        "",
        0,
    );
    fake.sync(true);
    fake.answer("runlog", "error: boom\n", "", 0);
    let path = fake.path.clone();
    let agents = crate::agents::Scanner::new(move || path.clone());
    let mut item = fake
        .hub
        .find_item(&fake.repo, WorkKind::PullRequest, 5)
        .unwrap();
    item.checks = vec![GhCheck {
        name: "test".to_owned(),
        status: "COMPLETED".to_owned(),
        conclusion: "FAILURE".to_owned(),
        details_url: "https://github.com/o/r/actions/runs/42".to_owned(),
        workflow_name: "test".to_owned(),
    }];
    let event = |event_kind: HubEventKind| HubEvent {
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
        summary: String::new(),
        read: false,
    };

    // Only a failed CI is fetched for, and only for an item without an excerpt.
    crate::autopilot::prefetch_ci_failures(
        agents.clone(),
        fake.hub.clone(),
        &[event(HubEventKind::PrOpened)],
        std::slice::from_ref(&item),
    );

    let mut with_excerpt = item.clone();
    with_excerpt.ci_failure_excerpt = Some("old".to_owned());
    crate::autopilot::prefetch_ci_failures(
        agents.clone(),
        fake.hub.clone(),
        &[event(HubEventKind::PrCiFailed)],
        &[with_excerpt],
    );

    // Listed first, an issue of the same number and a pull request of another repository
    // whose checks fail in other runs: only the event's own pull request is fetched for.
    let failing_in = |run: &str| {
        vec![GhCheck {
            conclusion: "FAILURE".to_owned(),
            details_url: format!("https://github.com/o/r/actions/runs/{run}"),
            ..item.checks[0].clone()
        }]
    };

    let mut issue = item.clone();
    issue.kind = WorkKind::Issue;
    issue.checks = failing_in("98");

    let mut elsewhere = item.clone();
    elsewhere.repo_path = "/elsewhere".to_owned();
    elsewhere.checks = failing_in("99");
    crate::autopilot::prefetch_ci_failures(
        agents,
        fake.hub.clone(),
        &[event(HubEventKind::PrCiFailed)],
        &[issue, elsewhere, item.clone()],
    );

    let mut tries = 0;
    let excerpt = loop {
        let found = fake
            .hub
            .find_item(&fake.repo, WorkKind::PullRequest, 5)
            .unwrap()
            .ci_failure_excerpt;
        if let Some(excerpt) = found {
            break excerpt;
        }

        tries += 1;
        assert!(tries < 600, "the log was never fetched: {:?}", fake.calls());
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    assert_eq!(excerpt, "error: boom");

    let runs = fake
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("run view"))
        .count();
    assert_eq!(runs, 1);
    assert!(
        fake.calls()
            .contains(&"run view 42 --log-failed".to_owned()),
        "{:?}",
        fake.calls()
    );
}

#[test]
fn a_tick_that_panics_does_not_end_the_scheduler() {
    let fake = Fake::new("hub-scheduler-panic");
    let (ticked, ticks) = std::sync::mpsc::channel();
    fake.hub.start_scheduler(
        Arc::new(|| SyncPace {
            interval_secs: 600,
            autopilot: false,
        }),
        Arc::new(|| false),
        Arc::new(move || {
            ticked.send(()).unwrap();
            panic!("a tick's panic");
        }),
    );

    for tick in 0..2 {
        fake.hub.wake_scheduler();
        let came = ticks.recv_timeout(Duration::from_secs(20));
        assert!(came.is_ok(), "tick {tick} never came");
    }
    fake.hub.stop_scheduler();
}

#[test]
fn a_wake_before_the_scheduler_starts_leaves_its_grace_in_place() {
    let fake = Fake::new("hub-scheduler-early-wake");
    fake.hub.wake_scheduler();

    let ticks = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counted = Arc::clone(&ticks);
    fake.hub.start_scheduler(
        Arc::new(|| SyncPace {
            interval_secs: 600,
            autopilot: false,
        }),
        Arc::new(|| false),
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            false
        }),
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(ticks.load(Ordering::SeqCst), 0, "still in its grace");
    fake.hub.stop_scheduler();

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while fake.hub.scheduler.running.load(Ordering::SeqCst) {
        assert!(std::time::Instant::now() < deadline, "never ended");
        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(
        ticks.load(Ordering::SeqCst),
        0,
        "stopped before it ever ticked"
    );
}

#[test]
fn the_scheduler_syncs_a_selected_repository_when_woken_and_ends_when_stopped() {
    let fake = Fake::new("hub-scheduler");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    lock(&fake.hub.inner).repos.push(MonitoredRepo {
        path: fake.repo.clone(),
        selected: true,
        added_at: 0,
    });

    let ticks = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let counted = Arc::clone(&ticks);
    fake.hub.start_scheduler(
        Arc::new(|| SyncPace {
            interval_secs: 600,
            autopilot: false,
        }),
        Arc::new(|| false),
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            false
        }),
    );

    // Started twice, it runs once.
    fake.hub.start_scheduler(
        Arc::new(|| SyncPace {
            interval_secs: 600,
            autopilot: false,
        }),
        Arc::new(|| false),
        Arc::new(|| panic!("a second scheduler")),
    );

    // Woken, it skips its start-up grace and syncs the due repository.
    fake.hub.wake_scheduler();

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while fake.hub.find_item(&fake.repo, WorkKind::Issue, 1).is_none()
        || ticks.load(Ordering::SeqCst) == 0
    {
        assert!(std::time::Instant::now() < deadline, "{:?}", fake.calls());
        std::thread::sleep(Duration::from_millis(20));
    }

    fake.hub.stop_scheduler();
    while fake.hub.scheduler.running.load(Ordering::SeqCst) {
        assert!(
            std::time::Instant::now() < deadline,
            "the scheduler never ended"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn ai_evaluation_respects_revision_across_sync_set_and_cache_reload() {
    let fake = Fake::new("hub-ai-eval-revision");
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let issue_rev1 = evaluate_issue(
        &fake.repo,
        "repo",
        github::GhIssue {
            number: 12,
            title: "Crash in parser".to_owned(),
            body: "Segfaults on bad input.".to_owned(),
            url: "https://github.com/o/r/issues/12".to_owned(),
            labels: vec!["bug".to_owned()],
            assignees: Vec::new(),
            author: "alice".to_owned(),
            created_at: "2026-12-01T00:00:00Z".to_owned(),
            updated_at: "2026-12-01T00:00:00Z".to_owned(),
        },
        Vec::new(),
        &[],
    );
    fake.hub.seed_snapshot(&fake.repo, vec![issue_rev1.clone()]);
    fake.hub.open_repo(&fake.repo).unwrap();

    let eval_rev1 = IssueEvaluation {
        evaluated_at: 1_000,
        repo_head: repo.head().ok().flatten(),
        issue_revision: issue_rev1.revision.clone(),
        agent: "Claude · haiku".to_owned(),
        relevance: IssueRelevance::PossiblyFixed,
        summary: "Already addressed in recent commit.".to_owned(),
        considerations: vec!["Check tests".to_owned()],
        priority: Priority::P3,
        priority_score: 12,
        priority_reason: "Likely already fixed".to_owned(),
        recommended_lane: Lane::Easy,
        lane_reason: "Only verification needed".to_owned(),
        duplicate_of: None,
    };

    // Stale revision is rejected by set_ai_evaluation.
    let mut wrong_rev = eval_rev1.clone();
    wrong_rev.issue_revision = "2026-12-09T00:00:00Z".to_owned();
    assert_eq!(
        fake.hub
            .set_ai_evaluation(&fake.repo, WorkKind::Issue, 12, wrong_rev),
        eval::AiEvalApply::SupersededOrMissing
    );
    assert!(
        fake.hub
            .find_item(&fake.repo, WorkKind::Issue, 12)
            .unwrap()
            .ai_evaluation
            .is_none()
    );

    // Matching revision applies and persists to hub-cache.json.
    assert_eq!(
        fake.hub
            .set_ai_evaluation(&fake.repo, WorkKind::Issue, 12, eval_rev1.clone()),
        eval::AiEvalApply::Applied
    );

    let stored = fake.hub.find_item(&fake.repo, WorkKind::Issue, 12).unwrap();
    assert_eq!(stored.priority, Priority::P3);
    assert_eq!(stored.priority_score, 12);
    assert_eq!(stored.recommended_lane, Lane::Easy);

    // Manual memory refresh (`evaluate_item`) keeps matching AI priority/lane consistent.
    let refreshed = fake
        .hub
        .evaluate_item(&fake.repo, WorkKind::Issue, 12, false)
        .unwrap();
    assert_eq!(refreshed.priority, Priority::P3);
    assert_eq!(refreshed.priority_score, 12);
    assert_eq!(refreshed.recommended_lane, Lane::Easy);
    assert!(refreshed.ai_evaluation.is_some());

    // Reloading `hub-cache.json` after a restart preserves AI priority/lane.
    let reloaded = cache::load_repo_cache(&repo).expect("cache written");
    assert_eq!(reloaded.items.len(), 1);
    assert_eq!(reloaded.items[0].priority, Priority::P3);
    assert_eq!(reloaded.items[0].priority_score, 12);
    assert_eq!(reloaded.items[0].recommended_lane, Lane::Easy);
    assert!(reloaded.items[0].ai_evaluation.is_some());

    // When a sync brings a newer GitHub revision (`rev-2`), `carry_sync_state` does NOT overwrite
    // the new revision's heuristic priority/lane with the old revision's AI evaluation.
    let issue_rev2 = evaluate_issue(
        &fake.repo,
        "repo",
        github::GhIssue {
            number: 12,
            title: "P0 production outage crash".to_owned(),
            body: "Urgent regression in prod.".to_owned(),
            url: "https://github.com/o/r/issues/12".to_owned(),
            labels: vec!["p0".to_owned(), "bug".to_owned()],
            assignees: Vec::new(),
            author: "alice".to_owned(),
            created_at: "2026-12-01T00:00:00Z".to_owned(),
            updated_at: "2026-12-12T00:00:00Z".to_owned(),
        },
        Vec::new(),
        &[],
    );
    let mut synced = vec![issue_rev2.clone()];
    cache::carry_sync_state(&[stored], &mut synced, false);
    assert!(synced[0].ai_evaluation.is_none());
    assert_eq!(synced[0].priority, issue_rev2.priority);
    assert_eq!(synced[0].priority_score, issue_rev2.priority_score);
}

#[test]
fn pr_ai_evaluation_is_dropped_when_ci_or_mergeable_status_changes() {
    let fake = Fake::new("hub-pr-ai-eval-carry");
    let make_pr = |checks_state: &str, mergeable: &str| {
        evaluate_pr(
            &fake.repo,
            "repo",
            github::GhPr {
                number: 12,
                title: "Add feature".to_owned(),
                body: "Small clean PR.".to_owned(),
                url: "https://github.com/o/r/pull/12".to_owned(),
                labels: Vec::new(),
                assignees: Vec::new(),
                author: "alice".to_owned(),
                head_ref: "feat/add".to_owned(),
                head_oid: "aaa111".to_owned(),
                base_ref: "main".to_owned(),
                is_draft: false,
                is_cross_repository: false,
                mergeable: mergeable.to_owned(),
                merge_state: String::new(),
                auto_merge: false,
                review_decision: String::new(),
                checks_state: checks_state.to_owned(),
                checks: Vec::new(),
                additions: 20,
                deletions: 5,
                changed_files: 2,
                created_at: "2026-12-01T00:00:00Z".to_owned(),
                updated_at: "2026-12-01T00:00:00Z".to_owned(),
            },
            Vec::new(),
            &[],
        )
    };

    let mut prev_pr = make_pr("passing", "MERGEABLE");
    prev_pr.apply_ai_evaluation(IssueEvaluation {
        evaluated_at: 2_000,
        repo_head: None,
        issue_revision: prev_pr.revision.clone(),
        agent: "Claude · haiku".to_owned(),
        relevance: IssueRelevance::Relevant,
        summary: "Clean small PR.".to_owned(),
        considerations: Vec::new(),
        priority: Priority::P3,
        priority_score: 20,
        priority_reason: "Low risk".to_owned(),
        recommended_lane: Lane::Easy,
        lane_reason: "Straightforward".to_owned(),
        duplicate_of: None,
    });

    prev_pr.brief = Some(brief::PrBrief {
        head_oid: prev_pr.head_oid.clone().unwrap(),
        written_at: 2_000,
        agent: "Claude · haiku".to_owned(),
        needs_review: false,
        reason: "A patch update".to_owned(),
        summary: "Moves tokio.".to_owned(),
        look_at: Vec::new(),
    });

    // Same revision + same status carries the PR evaluation forward.
    let mut unchanged = vec![make_pr("passing", "MERGEABLE")];
    cache::carry_sync_state(std::slice::from_ref(&prev_pr), &mut unchanged, false);
    assert!(unchanged[0].ai_evaluation.is_some());
    assert_eq!(unchanged[0].priority, Priority::P3);

    // Same revision (`updated_at:head_oid`) but CI just failed: drop stale PR evaluation so fresh
    // heuristic priority takes effect immediately.
    let failing_fresh = make_pr("failing", "MERGEABLE");
    assert!(
        failing_fresh.priority_reason.contains("CI failing"),
        "{}",
        failing_fresh.priority_reason
    );

    let mut synced = vec![failing_fresh.clone()];
    cache::carry_sync_state(std::slice::from_ref(&prev_pr), &mut synced, false);
    assert!(synced[0].ai_evaluation.is_none());
    assert_eq!(synced[0].priority_score, failing_fresh.priority_score);

    // The brief is of the commit, whatever its checks say, and of the base it was read against.
    assert_eq!(synced[0].brief, prev_pr.brief);

    let mut pushed = failing_fresh.clone();
    pushed.head_oid = Some("another".to_owned());
    let mut retargeted = failing_fresh;
    retargeted.base_ref = Some("release".to_owned());
    let mut moved_on = vec![pushed];
    cache::carry_sync_state(std::slice::from_ref(&prev_pr), &mut moved_on, false);
    assert_eq!(moved_on[0].brief, None);

    let mut moved_on = vec![retargeted];
    cache::carry_sync_state(&[prev_pr], &mut moved_on, false);
    assert_eq!(moved_on[0].brief, None);
}

/// The pull requests `gh pr list` answers with: number 5, a draft or not.
fn one_pr(draft: bool) -> String {
    format!(
        r#"[{{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","isDraft":{draft},"headRefOid":"abc","updatedAt":"2026-12-01T00:00:00Z"}}]"#
    )
}

/// A fake whose repository is selected and synced once, holding draft pull request 5.
fn watching_a_draft(name: &str) -> Fake {
    let fake = Fake::new(name);
    monitor(&fake);
    lock(&fake.hub.inner).repos[0].selected = true;
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", "[]", "", 0);
    fake.answer("prs", &one_pr(true), "", 0);
    fake.sync(true);
    assert!(fake.events.try_recv().is_err(), "a first sync raises none");

    fake
}

/// The kinds of the events the listener was given, waiting a moment for the first.
fn raised(fake: &Fake) -> Vec<HubEventKind> {
    let mut kinds = Vec::new();
    let mut wait = std::time::Duration::from_secs(5);
    while let Ok(events) = fake.events.recv_timeout(wait) {
        kinds.extend(events.iter().map(|event| event.event_kind));
        wait = std::time::Duration::from_millis(50);
    }

    kinds
}

#[test]
fn marking_ready_here_raises_the_event_once_already_read_and_no_fetch_raises_it_again() {
    let fake = watching_a_draft("hub-ready-event");
    fake.hub.mark_ready(&fake.repo, "5");
    assert_eq!(raised(&fake), [HubEventKind::PrReadyForReview]);

    let feed = lock(&fake.hub.inner).events.all();
    assert_eq!(feed.len(), 1);
    assert!(feed[0].read, "the engineer's own click is not news");
    assert_eq!((feed[0].kind, feed[0].number), (WorkKind::PullRequest, 5));

    // Marked again, with nothing to draw ready: no second event.
    fake.hub.mark_ready(&fake.repo, "5");

    // A fetch that read GitHub before the change still lists a draft: it stays ready here,
    // so the fetch after it finds no draft turned ready.
    let state = fake.sync(true);
    assert!(!state.items[0].is_draft);
    fake.answer("prs", &one_pr(false), "", 0);
    let state = fake.sync(true);
    assert!(!state.items[0].is_draft);
    assert_eq!(raised(&fake), []);
    assert_eq!(lock(&fake.hub.inner).events.all().len(), 1);
    assert!(
        lock(&fake.hub.inner).by_path[&fake.repo]
            .marked_ready
            .is_empty(),
        "listed ready, it is let go"
    );

    // From then on a fetch says what GitHub holds: a draft again, and ready again is news.
    fake.answer("prs", &one_pr(true), "", 0);
    assert!(fake.sync(true).items[0].is_draft);
    fake.answer("prs", &one_pr(false), "", 0);
    fake.sync(true);
    assert_eq!(raised(&fake), [HubEventKind::PrReadyForReview]);
    assert!(!lock(&fake.hub.inner).events.all()[0].read);
}

/// Each full fetch hands what it read, and when that read started, to the items listener
/// before the pages are told, a pull request marked ready here still drawn ready included; a
/// sync that found nothing new, and one that failed, hand nothing.
#[test]
fn a_full_fetch_hands_its_items_to_the_items_listener() {
    use std::sync::atomic::Ordering;

    let fake = watching_a_draft("hub-items-listener");
    let (sender, read) = mpsc::channel();
    let told = Arc::clone(&fake.told);
    fake.hub.set_items_listener(Arc::new(
        move |path: &str, items: &[HubItem], read_at: u64| {
            let drafts: Vec<(u64, bool)> = items
                .iter()
                .filter(|item| item.kind == WorkKind::PullRequest)
                .map(|item| (item.number, item.is_draft))
                .collect();
            let told = told.load(Ordering::SeqCst);
            drop(sender.send((path.to_owned(), drafts, read_at, told)));
        },
    ));
    fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"1\"\n\n[]", "", 0);
    fake.answer("prs", &one_pr(false), "", 0);

    let started = now_secs();
    let told_before = fake.told.load(Ordering::SeqCst);

    fake.sync(true);

    let (path, drafts, read_at, told_then) = read.try_recv().unwrap();
    assert_eq!((path, drafts), (fake.repo.clone(), vec![(5, false)]));
    assert!(read_at >= started && read_at <= now_secs(), "{read_at}");
    assert_eq!(
        told_then, told_before,
        "the listener runs before the pages are told"
    );
    assert!(fake.told.load(Ordering::SeqCst) > told_before);

    // Nothing new on GitHub: the lists are not read, and nothing is handed on.
    fake.answer("api", "HTTP/2.0 304 Not Modified\n\n", "gh: HTTP 304\n", 1);
    let lists = || {
        fake.calls()
            .iter()
            .filter(|c| c.starts_with("pr list"))
            .count()
    };
    let listed = lists();

    fake.sync(false);
    assert_eq!(lists(), listed, "the 304 shortcut was taken");
    assert!(
        read.try_recv().is_err(),
        "a sync that found nothing new read nothing"
    );

    fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"2\"\n\n[]", "", 0);
    fake.answer("prs", &one_pr(true), "", 0);
    fake.sync(true);
    assert_eq!(read.try_recv().unwrap().1, [(5, true)]);

    // Marked ready here, then fetched as GitHub was before the change: drawn ready.
    fake.hub.mark_ready(&fake.repo, "5");
    fake.sync(true);
    assert_eq!(read.try_recv().unwrap().1, [(5, false)]);

    fake.answer("prs", "", "gh: HTTP 502\n", 1);
    fake.sync(true);
    assert!(read.try_recv().is_err(), "a failed sync read nothing");
}

#[test]
fn a_pull_request_marked_ready_here_is_kept_ready_only_within_the_grace() {
    let draft = || {
        let mut item = evaluate_pr(
            "/r",
            "r",
            serde_json::from_str::<Vec<github::GhPr>>(&one_pr(true))
                .unwrap()
                .remove(0),
            Vec::new(),
            &[],
        );
        item.is_draft = true;
        vec![item]
    };

    let now = 10_000;
    // Within the grace: drawn ready, and kept for the next fetch.
    let (mut pending, mut items) = (vec![(5, now - CREATED_GRACE_SECS + 1)], draft());
    keep_ready(&mut pending, &mut items, now);
    assert!(!items[0].is_draft);
    assert_eq!(pending.len(), 1);

    // The grace over, or a clock set back: GitHub's draft stands, and the entry goes.
    for at in [now - CREATED_GRACE_SECS, now + 1] {
        let (mut pending, mut items) = (vec![(5, at)], draft());
        keep_ready(&mut pending, &mut items, now);
        assert!(items[0].is_draft, "{at}");
        assert!(pending.is_empty(), "{at}");
    }

    // Another pull request's entry, or one left out of the fetch, changes nothing and goes.
    let (mut pending, mut items) = (vec![(6, now)], draft());
    keep_ready(&mut pending, &mut items, now);
    assert!(items[0].is_draft);
    assert_eq!(pending, []);

    // An issue of the same number is not the pull request.
    let (mut pending, mut items) = (vec![(5, now)], draft());
    items[0].kind = WorkKind::Issue;
    keep_ready(&mut pending, &mut items, now);
    assert!(items[0].is_draft);
}

#[test]
fn nothing_is_raised_here_for_a_repository_not_watched_or_a_pull_request_not_held() {
    // Not selected: a sync raises no events for it either.
    let fake = watching_a_draft("hub-ready-unwatched");
    lock(&fake.hub.inner).repos[0].selected = false;
    fake.hub.mark_ready(&fake.repo, "5");

    // Selected, but its snapshot is from while it was not.
    let other = watching_a_draft("hub-ready-stale");
    lock(&other.hub.inner)
        .by_path
        .get_mut(&other.repo)
        .unwrap()
        .unwatched = true;
    other.hub.mark_ready(&other.repo, "5");

    // Never synced.
    let cold = watching_a_draft("hub-ready-cold");
    lock(&cold.hub.inner)
        .by_path
        .get_mut(&cold.repo)
        .unwrap()
        .has_synced_once = false;
    cold.hub.mark_ready(&cold.repo, "5");

    // Not in the snapshot.
    let absent = watching_a_draft("hub-ready-absent");
    absent
        .hub
        .raise_here(&absent.repo, 9, HubEventKind::PrReadyForReview);
    for fake in [&fake, &other, &cold, &absent] {
        assert!(
            fake.events
                .recv_timeout(std::time::Duration::from_millis(100))
                .is_err()
        );
        assert_eq!(lock(&fake.hub.inner).events.all().len(), 0);
    }
}

#[test]
fn a_pull_request_opened_here_raises_its_opening_once_draft_or_ready() {
    let fake = watching_a_draft("hub-opened-event");
    let opened = |number: u64, is_draft| crate::run::OpenedPullRequest {
        number,
        url: format!("https://github.com/o/r/pull/{number}"),
        title: "Add".to_owned(),
        body: String::new(),
        head_ref: "postil/R1".to_owned(),
        head_oid: "def".to_owned(),
        base_ref: "main".to_owned(),
        is_draft,
        changed_files: 1,
    };
    fake.hub
        .record_opened_pr(Path::new(&fake.repo), &opened(7, true));

    // A draft too: Autopilot reviews a draft Postil opened before it is marked ready.
    assert_eq!(raised(&fake), [HubEventKind::PrOpened]);
    fake.hub
        .record_opened_pr(Path::new(&fake.repo), &opened(8, false));
    assert_eq!(raised(&fake), [HubEventKind::PrOpened]);

    // One the Hub holds already (`gh pr create` found it open) is not opened again.
    fake.hub
        .record_opened_pr(Path::new(&fake.repo), &opened(8, false));
    assert_eq!(raised(&fake), []);

    // The fetch that lists it finds it in the snapshot: no second opening.
    fake.answer(
        "prs",
        r#"[{"number":5,"title":"Fix","url":"https://github.com/o/r/pull/5","isDraft":true,"headRefOid":"abc","updatedAt":"2026-12-01T00:00:00Z"},{"number":7,"title":"Add","url":"https://github.com/o/r/pull/7","isDraft":true,"headRefOid":"def","updatedAt":"2026-12-01T00:00:00Z"},{"number":8,"title":"Add","url":"https://github.com/o/r/pull/8","isDraft":false,"headRefOid":"def","updatedAt":"2026-12-01T00:00:00Z"}]"#,
        "",
        0,
    );
    fake.sync(true);
    assert_eq!(raised(&fake), []);
}

/// Each pull request marked ready here is kept ready on its own: marking a second one does
/// not let go of the first, and marking one again keeps one entry for it.
#[test]
fn pull_requests_marked_ready_here_are_each_kept_once() {
    let fake = Fake::new("hub-ready-two");
    monitor(&fake);
    lock(&fake.hub.inner).repos[0].selected = true;
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", "[]", "", 0);

    let five = one_pr(true);
    let six = five
        .replace("\"number\":5", "\"number\":6")
        .replace("pull/5", "pull/6");
    let both = format!(
        "{},{}",
        five.trim_end_matches(']'),
        six.trim_start_matches('[')
    );
    fake.answer("prs", &both, "", 0);
    fake.sync(true);
    {
        // The heads are of when the full fetch started, no later than it landed.
        let inner = lock(&fake.hub.inner);
        let state = &inner.by_path[&fake.repo];
        assert!(state.heads_read_at.is_some(), "a full fetch landed");
        assert!(state.heads_read_at <= state.last_full_fetch);
    }

    let kept = || {
        let mut numbers: Vec<u64> = lock(&fake.hub.inner).by_path[&fake.repo]
            .marked_ready
            .iter()
            .map(|&(number, _)| number)
            .collect();
        numbers.sort_unstable();
        numbers
    };

    assert!(!fake.hub.is_settling(&fake.repo, 5));
    fake.hub.mark_ready(&fake.repo, "5");
    fake.hub.mark_ready(&fake.repo, "6");
    assert_eq!(kept(), [5, 6]);

    // Their checks are still to be told, and no other pull request's.
    assert!(fake.hub.is_settling(&fake.repo, 5));
    assert!(!fake.hub.is_settling(&fake.repo, 7));
    assert!(!fake.hub.is_settling("/no/such/repository", 5));
    fake.hub.mark_ready(&fake.repo, "5");
    assert_eq!(kept(), [5, 6]);
}

/// An open issue `number` of `repo`, as a sync lists it.
fn open_issue(repo: &str, number: u64, title: &str) -> HubItem {
    evaluate_issue(
        repo,
        "repo",
        github::GhIssue {
            number,
            title: title.to_owned(),
            body: String::new(),
            url: format!("https://github.com/o/r/issues/{number}"),
            labels: Vec::new(),
            assignees: Vec::new(),
            author: "alice".to_owned(),
            created_at: "2026-12-01T00:00:00Z".to_owned(),
            updated_at: "2026-12-01T00:00:00Z".to_owned(),
        },
        Vec::new(),
        &[],
    )
}

/// What an evaluation says an issue repeats is kept only for an older issue that is open in
/// the same repository: not the issue itself, not a newer one, not a pull request's number,
/// not one the snapshot does not hold.
#[test]
fn an_evaluation_s_duplicate_is_kept_only_for_an_older_open_issue_of_the_repository() {
    let fake = Fake::new("hub-ai-eval-duplicate");
    let mut pr = open_issue(&fake.repo, 12, "A pull request");
    pr.kind = WorkKind::PullRequest;

    let issues = [
        open_issue(&fake.repo, 13, "Round the fees once"),
        open_issue(&fake.repo, 14, "Fees are rounded twice"),
        open_issue(&fake.repo, 15, "Split the slot lock"),
    ];
    let mut items = issues.to_vec();
    items.push(pr);
    fake.hub.seed_snapshot(&fake.repo, items);
    fake.hub.open_repo(&fake.repo).unwrap();

    let kept = |number: u64, claimed: Option<u64>| {
        let item = fake
            .hub
            .find_item(&fake.repo, WorkKind::Issue, number)
            .unwrap();
        let eval = IssueEvaluation {
            evaluated_at: 1_000,
            repo_head: None,
            issue_revision: item.revision,
            agent: "Claude".to_owned(),
            relevance: IssueRelevance::Relevant,
            summary: "Asks what another issue asks.".to_owned(),
            considerations: Vec::new(),
            priority: Priority::P2,
            priority_score: 50,
            priority_reason: "Plain".to_owned(),
            recommended_lane: Lane::Easy,
            lane_reason: "Small".to_owned(),
            duplicate_of: claimed,
        };
        assert_eq!(
            fake.hub
                .set_ai_evaluation(&fake.repo, WorkKind::Issue, number, eval),
            eval::AiEvalApply::Applied
        );

        fake.hub
            .find_item(&fake.repo, WorkKind::Issue, number)
            .unwrap()
            .ai_evaluation
            .unwrap()
            .duplicate_of
    };
    assert_eq!(kept(14, Some(13)), Some(13));
    assert_eq!(kept(14, None), None);
    assert_eq!(kept(14, Some(14)), None, "itself");
    assert_eq!(kept(14, Some(15)), None, "a newer issue");
    assert_eq!(kept(14, Some(12)), None, "a pull request");
    assert_eq!(kept(14, Some(11)), None, "not open here");
    assert_eq!(
        kept(13, Some(14)),
        None,
        "the older of the two is never the duplicate"
    );

    // What an evaluation is shown: the other open issues, newest first, no pull request.
    let titled = |number: u64, title: &str| (number, title.to_owned());
    assert_eq!(
        fake.hub.other_open_issues(&fake.repo, 14, 50),
        [
            titled(15, "Split the slot lock"),
            titled(13, "Round the fees once")
        ]
    );
    assert_eq!(
        fake.hub.other_open_issues(&fake.repo, 13, 1),
        [titled(15, "Split the slot lock")]
    );
    assert_eq!(fake.hub.other_open_issues("/no/such/repository", 1, 50), []);
    assert!(fake.hub.is_open_issue(&fake.repo, 13));
    assert!(!fake.hub.is_open_issue(&fake.repo, 12), "a pull request");
    assert!(!fake.hub.is_open_issue(&fake.repo, 11));
    assert!(!fake.hub.is_open_issue("/no/such/repository", 13));
}

/// Moves `fake`'s last sync and full fetch `secs` back, as though that long had passed.
fn age_sync(fake: &Fake, secs: u64) {
    let mut inner = lock(&fake.hub.inner);
    let state = inner.by_path.get_mut(&fake.repo).unwrap();
    let then = now_secs() - secs;
    state.last_synced = Some(then);
    state.last_full_fetch = Some(then);
    state.heads_read_at = Some(then);
    drop(inner);
    age_cached_fetch(fake, then);
}

#[test]
fn with_autopilot_on_each_sync_at_the_interval_reads_the_lists_though_the_feed_is_unchanged() {
    let fake = Fake::new("hub-sync-autopilot-pace");
    fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"1\"\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);

    // The first sync tells the items' host, the second takes the feed's etag.
    fake.sync(false);
    fake.sync(false);
    fake.answer("api", "HTTP/2.0 304 Not Modified\n\n", "gh: HTTP 304\n", 1);
    let lists = || {
        fake.calls()
            .iter()
            .filter(|call| call.starts_with("issue list"))
            .count()
    };

    let set_pace = |autopilot: bool| {
        lock(&fake.hub.inner).pace = Some(SyncPace {
            interval_secs: 60,
            autopilot,
        });
    };

    // Autopilot off: a minute after a full fetch, an unchanged feed stands in for one.
    set_pace(false);
    age_sync(&fake, 60);

    let before = lists();

    fake.sync(false);
    assert_eq!(lists(), before, "the shortcut holds with Autopilot off");

    // Autopilot on, with the same interval: the lists are read again, as the feed may not
    // show a push made outside Postil for minutes.
    set_pace(true);
    age_sync(&fake, 60);
    fake.sync(false);
    assert_eq!(lists(), before + 1, "a full fetch at the interval");

    // Sooner than the interval (a sync woken early), the shortcut still holds.
    fake.sync(false);
    assert_eq!(lists(), before + 1, "no full fetch before the interval");

    // Turned off again: the next sync at the interval takes the shortcut once more.
    set_pace(false);
    age_sync(&fake, 60);
    fake.sync(false);
    assert_eq!(
        lists(),
        before + 1,
        "the shortcut is back with Autopilot off"
    );

    // But not past `FULL_REFRESH_SECS`.
    age_sync(&fake, FULL_REFRESH_SECS);
    fake.sync(false);
    assert_eq!(lists(), before + 2, "a full fetch every 15 minutes still");
}

#[test]
fn sync_due_records_the_pace_for_the_next_sync_and_starts_none_for_one_under_way_or_unselected() {
    let fake = Fake::new("hub-sync-due-pace");
    let other = fake.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    Repo::init(&other).unwrap();

    let other = other.to_string_lossy().into_owned();
    {
        let mut inner = lock(&fake.hub.inner);
        for (path, selected) in [(&fake.repo, true), (&other, false)] {
            inner.repos.push(MonitoredRepo {
                path: path.clone(),
                selected,
                added_at: 0,
            });
            inner.by_path.insert(
                path.clone(),
                RepoSyncState {
                    // Under way, for the selected one.
                    syncing: selected,
                    generation: 7,
                    last_synced: Some(now_secs() - 3_600),
                    ..RepoSyncState::default()
                },
            );
        }
    }
    assert_eq!(lock(&fake.hub.inner).full_refresh_secs(), FULL_REFRESH_SECS);

    let on = SyncPace {
        interval_secs: 60,
        autopilot: true,
    };
    fake.hub.sync_due(on, false);
    let inner = lock(&fake.hub.inner);
    assert_eq!(inner.pace, Some(on));
    assert_eq!(inner.full_refresh_secs(), 60);

    // Neither started a sync: one is under way, and the other is not selected.
    for path in [&fake.repo, &other] {
        assert_eq!(inner.by_path[path].generation, 7, "{path}");
    }

    assert_eq!(inner.sync_generation, 0);
    drop(inner);
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());

    fake.hub.sync_due(
        SyncPace {
            interval_secs: 60,
            autopilot: false,
        },
        false,
    );
    assert_eq!(
        lock(&fake.hub.inner).full_refresh_secs(),
        FULL_REFRESH_SECS,
        "Autopilot turned off holds from the next wake"
    );
}

/// Moves `fake`'s last sync and full fetch to `secs` ago, sets the pace to Autopilot on at a
/// 60-second interval, and has the events feed say nothing changed.
fn autopilot_at_a_minute(fake: &Fake, secs: u64) {
    age_sync(fake, secs);
    lock(&fake.hub.inner).pace = Some(SyncPace {
        interval_secs: 60,
        autopilot: true,
    });
    fake.answer("api", "HTTP/2.0 304 Not Modified\n\n", "gh: HTTP 304\n", 1);
}

/// Takes `repo`'s fetch lock, as another window would, once it is free. A child that another
/// test of this process forks holds a copy of every open file until it execs (`Command` forks
/// rather than spawns when it sets `PATH` for a program named bare, as Postil's git does), a
/// sync's lock that was just let go included, so the lock may stay held a moment after it was
/// dropped. Waited for up to [`FORKED_COPY_WAIT`]: a lock never let go still fails the test.
fn hold_fetch_once_free(repo: &Repo) -> std::fs::File {
    cache::hold_fetch(repo, FORKED_COPY_WAIT).expect("the lock is free")
}

/// How long [`hold_fetch_once_free`] waits out a forked child's copy of the lock: an exec takes
/// milliseconds, but a loaded machine running the whole suite may hold a child back far longer.
const FORKED_COPY_WAIT: Duration = Duration::from_secs(10);

/// A fake synced twice, so it holds issue 1 and the feed's etag.
fn synced_fake(name: &str) -> Fake {
    let fake = Fake::new(name);
    fake.answer("api", "HTTP/2.0 200 OK\nEtag: W/\"1\"\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    fake.sync(false);
    fake.sync(false);

    fake
}

fn count_calls(fake: &Fake, prefix: &str) -> usize {
    fake.calls()
        .iter()
        .filter(|call| call.starts_with(prefix))
        .count()
}

/// Waits until no sync of `fake`'s repository is under way.
fn wait_idle(fake: &Fake) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while lock(&fake.hub.inner).by_path[&fake.repo].syncing {
        assert!(std::time::Instant::now() < deadline, "{:?}", fake.calls());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn with_autopilot_on_the_scheduler_syncs_in_full_exactly_when_a_full_fetch_is_owed() {
    let fake = synced_fake("hub-scheduler-autopilot");
    lock(&fake.hub.inner).repos.push(MonitoredRepo {
        path: fake.repo.clone(),
        selected: true,
        added_at: 0,
    });

    let pace = SyncPace {
        interval_secs: 60,
        autopilot: true,
    };

    // A second short of the interval: not due. The sync is aged and judged on the clock's
    // whole seconds, so a step that a second passed during (a loaded machine) proves nothing,
    // and is taken again once any sync it started has ended.
    loop {
        let begun = now_secs();

        autopilot_at_a_minute(&fake, 59);

        let generation = lock(&fake.hub.inner).by_path[&fake.repo].generation;

        fake.hub.sync_due(pace, false);
        if now_secs() == begun {
            assert_eq!(
                lock(&fake.hub.inner).by_path[&fake.repo].generation,
                generation,
                "not due before the interval"
            );
            break;
        }

        wait_idle(&fake);
    }

    let lists = count_calls(&fake, "issue list");

    // At the interval, the scheduler's sync reads the lists, the feed unchanged though.
    autopilot_at_a_minute(&fake, 60);
    fake.hub.start_scheduler(
        Arc::new(move || pace),
        Arc::new(|| false),
        Arc::new(|| false),
    );
    fake.hub.wake_scheduler();

    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while count_calls(&fake, "issue list") == lists {
        assert!(std::time::Instant::now() < deadline, "{:?}", fake.calls());
        std::thread::sleep(Duration::from_millis(20));
    }

    fake.hub.stop_scheduler();
    wait_idle(&fake);

    let state = &lock(&fake.hub.inner).by_path[&fake.repo];
    assert!(
        state.last_full_fetch >= Some(now_secs() - 5),
        "{:?}",
        state.last_full_fetch
    );
}

#[test]
fn the_scheduler_reads_the_pace_again_each_time_it_wakes() {
    let fake = Fake::new("hub-scheduler-pace");
    let on = Arc::new(AtomicBool::new(false));
    let asked = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let (read_on, counted) = (Arc::clone(&on), Arc::clone(&asked));
    fake.hub.start_scheduler(
        Arc::new(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            SyncPace {
                interval_secs: 120,
                autopilot: read_on.load(Ordering::SeqCst),
            }
        }),
        Arc::new(|| false),
        Arc::new(|| false),
    );
    let wait_for = |autopilot: bool| {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        while lock(&fake.hub.inner).pace.map(|pace| pace.autopilot) != Some(autopilot) {
            assert!(std::time::Instant::now() < deadline, "never {autopilot}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };

    fake.hub.wake_scheduler();
    wait_for(false);
    assert_eq!(lock(&fake.hub.inner).full_refresh_secs(), FULL_REFRESH_SECS);

    // Turned on, as a settings save would, and woken as the save wakes it: no restart.
    on.store(true, Ordering::SeqCst);
    fake.hub.wake_scheduler();
    wait_for(true);
    assert_eq!(lock(&fake.hub.inner).full_refresh_secs(), 120);
    assert!(asked.load(Ordering::SeqCst) >= 2);
    fake.hub.stop_scheduler();
}

/// Another window's full fetch, written to the cache: `items` landed `ago` seconds ago.
fn other_window_fetched(fake: &Fake, items: &[HubItem], ago: u64) {
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let landed = now_secs() - ago;
    save_repo_cache(
        &repo,
        landed,
        items,
        SyncMarks {
            events_etag: Some("W/\"other\"".to_owned()),
            full_fetch: Some((landed - 2, landed)),
            ..SyncMarks::default()
        },
    );
}

/// Issue `number` as a full fetch would hold it.
fn listed_issue(fake: &Fake, number: u64) -> HubItem {
    let mut issue = fake
        .hub
        .find_item(&fake.repo, WorkKind::Issue, 1)
        .expect("issue 1 is listed");
    issue.number = number;
    issue.title = format!("Issue {number}");
    issue.url = format!("https://github.com/o/r/issues/{number}");

    issue
}

#[test]
fn a_full_fetch_another_window_made_within_the_interval_is_taken_rather_than_made_again() {
    let fake = synced_fake("hub-sync-adopt");
    // Nothing raised so far is of the test.
    while fake.events.try_recv().is_ok() {}

    let items = vec![listed_issue(&fake, 1), listed_issue(&fake, 2)];

    autopilot_at_a_minute(&fake, 120);
    other_window_fetched(&fake, &items, 5);

    let (lists, checks) = (count_calls(&fake, "issue list"), count_calls(&fake, "api"));
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let written = fs::read_to_string(cache_path(&repo)).unwrap();

    let taken = fake.sync(false);

    assert_eq!(
        (count_calls(&fake, "issue list"), count_calls(&fake, "api")),
        (lists, checks),
        "nothing asked of GitHub"
    );
    assert_eq!(taken.items.len(), 2);
    assert_eq!(taken.events_etag.as_deref(), Some("W/\"other\""));

    let landed = now_secs() - 5;
    assert!(
        taken
            .last_full_fetch
            .is_some_and(|at| at.abs_diff(landed) <= 1),
        "{:?}",
        taken.last_full_fetch
    );
    {
        let inner = lock(&fake.hub.inner);
        let state = &inner.by_path[&fake.repo];
        assert_eq!(
            state.heads_read_at,
            state.last_full_fetch.map(|at| at - 2),
            "the heads are as of when the other window's fetch started"
        );
    }
    assert_eq!(
        fs::read_to_string(cache_path(&repo)).unwrap(),
        written,
        "the cache is not written again"
    );

    // What changed raises its events here, once.
    let events = fake.events.recv_timeout(Duration::from_secs(20)).unwrap();
    assert_eq!(
        events
            .iter()
            .map(|event| (event.number, event.event_kind))
            .collect::<Vec<_>>(),
        [(2, HubEventKind::IssueOpened)]
    );
    fake.sync(false);
    assert_eq!(
        count_calls(&fake, "issue list"),
        lists,
        "the shortcut holds"
    );
    assert!(
        fake.events.try_recv().is_err(),
        "and nothing is raised twice"
    );

    // Older than the interval, the cache is not taken: the lists are read.
    autopilot_at_a_minute(&fake, 120);
    other_window_fetched(&fake, &[listed_issue(&fake, 1)], 60);
    fake.sync(false);
    assert_eq!(
        count_calls(&fake, "issue list"),
        lists + 1,
        "too old to take"
    );
}

#[test]
fn a_full_fetch_asked_for_reads_github_though_another_window_fetched_lately() {
    let fake = synced_fake("hub-sync-adopt-asked");
    let lists = count_calls(&fake, "issue list");
    // Sync all forces its fetch; Mark ready, or a Sync all that found the repository syncing,
    // asks the next one for it.
    for (n, forced) in [true, false].into_iter().enumerate() {
        autopilot_at_a_minute(&fake, 120);
        other_window_fetched(&fake, &[listed_issue(&fake, 1)], 5);
        if !forced {
            lock(&fake.hub.inner)
                .by_path
                .get_mut(&fake.repo)
                .unwrap()
                .full_fetch_wanted = true;
        }

        fake.sync(forced);
        assert_eq!(
            count_calls(&fake, "issue list"),
            lists + n + 1,
            "forced: {forced}"
        );
    }
}

#[test]
fn a_sync_waits_for_another_window_fetching_the_repository_and_takes_what_it_wrote() {
    let fake = synced_fake("hub-sync-fetch-lock");
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let lists = count_calls(&fake, "issue list");

    autopilot_at_a_minute(&fake, 120);

    // The other window is fetching.
    let other = hold_fetch_once_free(&repo);
    let generation = {
        let mut inner = lock(&fake.hub.inner);
        let state = inner.by_path.get_mut(&fake.repo).unwrap();
        state.syncing = true;
        state.generation += 1;
        state.generation
    };

    let hub = fake.hub.clone();
    let path = fake.repo.clone();
    let syncing = std::thread::spawn(move || hub.run_sync(&path, generation, false, false));

    std::thread::sleep(Duration::from_millis(300));
    assert!(
        lock(&fake.hub.inner).by_path[&fake.repo].syncing,
        "it waits"
    );
    assert_eq!(count_calls(&fake, "issue list"), lists);

    // It lands, and lets go.
    other_window_fetched(&fake, &[listed_issue(&fake, 1), listed_issue(&fake, 3)], 0);
    drop(other);
    syncing.join().unwrap();
    assert_eq!(count_calls(&fake, "issue list"), lists, "no second fetch");
    assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 3).is_some());
}

#[test]
fn a_full_fetch_another_window_started_before_this_one_s_is_not_taken_though_it_landed_later() {
    let fake = synced_fake("hub-sync-adopt-older-start");
    autopilot_at_a_minute(&fake, 120);

    // This window's last full fetch started 20 seconds ago; the other's started 30 seconds
    // ago and landed 5 seconds ago, after this one's: it may have read GitHub before a push
    // this one saw.
    {
        let mut inner = lock(&fake.hub.inner);
        let state = inner.by_path.get_mut(&fake.repo).unwrap();
        state.heads_read_at = Some(now_secs() - 20);
        state.last_full_fetch = Some(now_secs() - 120);
    }

    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let landed = now_secs() - 5;
    save_repo_cache(
        &repo,
        landed,
        &[listed_issue(&fake, 1), listed_issue(&fake, 4)],
        SyncMarks {
            events_etag: None,
            full_fetch: Some((now_secs() - 30, landed)),
            ..SyncMarks::default()
        },
    );

    let lists = count_calls(&fake, "issue list");

    fake.sync(false);
    assert_eq!(count_calls(&fake, "issue list"), lists + 1, "read again");
    assert!(fake.hub.find_item(&fake.repo, WorkKind::Issue, 4).is_none());
}

#[test]
fn a_sync_waits_out_a_stuck_window_once_then_only_tries_its_lock_until_it_is_free() {
    let mut fake = synced_fake("hub-sync-fetch-lock-stuck");
    fake.hub.fetch_wait = Duration::from_millis(300);
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let stuck = |fake: &Fake| lock(&fake.hub.inner).by_path[&fake.repo].fetch_lock_stuck;
    let lists = count_calls(&fake, "issue list");

    autopilot_at_a_minute(&fake, 120);

    let other = hold_fetch_once_free(&repo);

    // The first sync waits the whole wait, then fetches without the lock.
    let begun = std::time::Instant::now();

    fake.sync(false);
    assert!(begun.elapsed() >= Duration::from_millis(300), "it waited");
    assert_eq!(count_calls(&fake, "issue list"), lists + 1, "and went on");
    assert!(stuck(&fake));

    // The next only tries it.
    fake.hub.fetch_wait = Duration::from_secs(60);
    autopilot_at_a_minute(&fake, 120);

    let begun = std::time::Instant::now();

    fake.sync(false);
    assert!(begun.elapsed() < Duration::from_secs(30), "no second wait");
    assert_eq!(count_calls(&fake, "issue list"), lists + 2);
    assert!(stuck(&fake), "still held");

    // Let go, the lock is taken again, and the other window is no longer taken as stuck. A
    // sync only tries it, so one that a forked child's copy of the lock beat (see
    // `hold_fetch_once_free`) leaves it to the next.
    drop(other);

    let deadline = std::time::Instant::now() + FORKED_COPY_WAIT;
    loop {
        autopilot_at_a_minute(&fake, 120);
        fake.sync(false);
        if !stuck(&fake) {
            break;
        }

        assert!(std::time::Instant::now() < deadline, "never taken again");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_forced_sync_waits_for_no_other_window_and_a_failed_sync_lets_the_lock_go() {
    let mut fake = synced_fake("hub-sync-fetch-lock-forced");
    fake.hub.fetch_wait = Duration::from_secs(60);
    let repo = Repo::open(Path::new(&fake.repo)).unwrap();
    let lists = count_calls(&fake, "issue list");
    let other = hold_fetch_once_free(&repo);
    let begun = std::time::Instant::now();

    fake.sync(true);
    assert!(
        begun.elapsed() < Duration::from_secs(30),
        "Sync all does not wait"
    );
    assert_eq!(count_calls(&fake, "issue list"), lists + 1);
    assert!(
        !lock(&fake.hub.inner).by_path[&fake.repo].fetch_lock_stuck,
        "nor takes the other window as stuck"
    );
    drop(other);
    drop(hold_fetch_once_free(&repo));

    // A sync that fails after taking the lock gives it back.
    fake.answer("issues", "", "gh: HTTP 502\n", 1);
    let failed = fake.sync(true);
    assert!(failed.error.is_some());
    hold_fetch_once_free(&repo);
}

/// Autopilot considers a repository's items as they stand only once a sync of it landed in
/// this process: another start's view of the same cache waits for its own sync. One not
/// selected is not watched.
#[test]
fn a_repository_is_watched_once_a_sync_of_it_landed_here() {
    let fake = Fake::new("hub-watched-here");
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", &issues(&[1]), "", 0);
    fake.answer("prs", "[]", "", 0);
    fake.hub.add_repo(Path::new(&fake.repo), false).unwrap();
    synced(&fake);

    let key = canonical_or_raw(&fake.repo);
    assert_eq!(fake.hub.watched_repos(), [(key.clone(), true)]);

    let numbers: Vec<u64> = fake
        .hub
        .items_of(&key)
        .iter()
        .map(|item| item.number)
        .collect();
    assert_eq!(numbers, [1]);

    // Another start, listing the repository: the cache the sync wrote is trusted there.
    let file = fake.dir.path().join("hub.json");
    save_json_relaxed(
        &file,
        &HubFile {
            version: HUB_VERSION,
            repos: vec![MonitoredRepo {
                path: key.clone(),
                selected: true,
                added_at: 100,
            }],
        },
    )
    .unwrap();

    let scanner = || crate::agents::Scanner::new(std::ffi::OsString::new);
    let started = HubManager::new(
        Some(file),
        scanner(),
        crate::memory::Memory::new(scanner()),
        Arc::new(|| {}),
    );
    assert!(started.has_snapshot(&key), "the cache is trusted");
    assert_eq!(started.watched_repos(), [(key.clone(), false)]);

    fake.hub.set_selected(&fake.repo, false);
    assert_eq!(fake.hub.watched_repos(), []);
}

/// Request `number` of run `run_id` of `item`'s pipeline, as it is asked.
fn asked(run_id: &str, number: usize, item: (WorkKind, u64)) -> crate::run::RunRequest {
    crate::run::RunRequest {
        run_id: run_id.to_owned(),
        request: crate::run::OpenRequest {
            number,
            kind: crate::run::RequestKind::Question,
            title: "Which one?".to_owned(),
        },
        item: Some(item),
        state: crate::run::RequestState::Asked,
    }
}

/// A run of an item's pipeline that waits for the engineer is news for them: an unread entry
/// of the feed, in its own words, that goes to no listener (Autopilot acts on GitHub's changes
/// only). An item the Hub does not show raises nothing (issue #271).
#[test]
fn a_run_waiting_for_the_engineer_raises_an_unread_event_for_its_item() {
    let fake = watching_a_draft("hub-agent-waits");
    let said = "An agent asks you: \u{201c}Which one?\u{201d}".to_owned();
    let raised = fake
        .hub
        .raise_for_engineer(
            &fake.repo,
            &asked("R2", 0, (WorkKind::PullRequest, 5)),
            HubEventKind::AgentWaits,
            said.clone(),
        )
        .expect("the pull request is in the snapshot");
    assert!(!raised.read);
    assert_eq!(raised.summary, said);

    let feed = lock(&fake.hub.inner).events.all();
    assert_eq!(feed, [raised]);
    assert_eq!(lock(&fake.hub.inner).events.unread_count(), 1);
    assert!(
        fake.events
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_err(),
        "no listener is told"
    );

    let absent = fake.hub.raise_for_engineer(
        &fake.repo,
        &asked("R2", 1, (WorkKind::Issue, 5)),
        HubEventKind::AgentWaits,
        said,
    );
    assert_eq!(absent, None, "no issue 5 in the snapshot");
}

/// The entry of a request that waits is marked read once the request closes, and stays in
/// the feed; one of a stage stopped as nobody answered stays unread (issue #286).
#[test]
fn a_closed_request_marks_its_waiting_entry_read_and_keeps_it() {
    let fake = watching_a_draft("hub-agent-waits-closed");
    let item = (WorkKind::PullRequest, 5);
    let waits = |run: &str, number| {
        fake.hub
            .raise_for_engineer(
                &fake.repo,
                &asked(run, number, item),
                HubEventKind::AgentWaits,
                "An agent asks you".to_owned(),
            )
            .expect("the pull request is in the snapshot")
    };
    let first = waits("R2", 0);
    let second = waits("R2", 1);
    let other = waits("R3", 0);
    let read = |id: &str| {
        lock(&fake.hub.inner)
            .events
            .all()
            .into_iter()
            .find(|event| event.id == id)
            .expect("kept in the feed")
            .read
    };

    fake.hub.close_request(&fake.repo, "R2", 1);
    assert!(read(&second.id));
    assert!(!read(&first.id), "another request of the run waits still");
    assert!(!read(&other.id), "a request of another run waits still");
    assert_eq!(lock(&fake.hub.inner).events.unread_count(), 2);

    // Closed again, or one never raised, it changes nothing.
    fake.hub.close_request(&fake.repo, "R2", 1);
    fake.hub.close_request(&fake.repo, "R9", 0);
    assert_eq!(lock(&fake.hub.inner).events.unread_count(), 2);

    let stopped = fake
        .hub
        .raise_for_engineer(
            &fake.repo,
            &asked("R2", 0, item),
            HubEventKind::AgentStopped,
            "Stopped".to_owned(),
        )
        .unwrap();

    fake.hub.close_request(&fake.repo, "R2", 0);
    assert!(read(&first.id));
    assert!(!read(&stopped.id), "the stop is news to read");
    assert_eq!(lock(&fake.hub.inner).events.all().len(), 4);
}

/// The fake's GraphQL reply for o/web, whose #6 says "Blocked on api#4": api#4 is `state`.
fn blockers_reply(state: &str) -> String {
    format!(
        r#"{{"data":{{"own":{{"issues":{{"nodes":[{{"number":6,"blockedBy":{{"nodes":[]}}}}]}}}},"r0":{{"i4":{{"state":"{state}"}}}}}}}}"#
    )
}

#[test]
fn a_blocked_issue_is_held_until_its_blocker_closes_and_then_said_ready() {
    let fake = Fake::new("hub-blocked");
    fake.answer(
        "issues",
        r#"[{"number":6,"title":"Due dates","url":"https://github.com/o/web/issues/6","body":"**Blocked on o/api#4**: no due date yet","updatedAt":"2026-12-01T00:00:00Z"}]"#,
        "",
        0,
    );
    fake.answer("prs", "[]", "", 0);
    fake.answer("graphql", &blockers_reply("OPEN"), "", 0);
    let first = fake.sync(true);
    assert_eq!(first.error, None);

    let blockers = &first.items[0].blocked_by;
    assert_eq!(blockers.len(), 1, "{blockers:?}");
    assert_eq!(blockers[0].reference, "api#4");
    assert_eq!(
        blockers[0].url.as_deref(),
        Some("https://github.com/o/api/issues/4")
    );

    let asked = fake
        .calls()
        .into_iter()
        .filter(|call| call.starts_with("api graphql"))
        .collect::<Vec<_>>();
    assert_eq!(asked.len(), 1, "one query for the repository");
    assert!(asked[0].contains("--hostname github.com"), "{}", asked[0]);

    // The cache keeps what blocks it, as the next start shows it.
    let cached = load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
    assert_eq!(cached.items[0].blocked_by, *blockers);

    // GitHub not answering keeps it blocked: a failure is never read as ready.
    fake.answer("graphql", "", "error connecting to api.github.com", 1);
    lock(&fake.hub.blockers).forget();

    let offline = fake.sync(true);
    assert_eq!(offline.items[0].blocked_by, *blockers);
    assert!(fake.events.try_recv().is_err(), "nothing changed");

    // Its blocker closed: the next full fetch past the sync interval finds it ready, and says so.
    fake.answer("graphql", &blockers_reply("CLOSED"), "", 0);
    lock(&fake.hub.blockers).forget();

    let ready = fake.sync(true);
    assert_eq!(ready.items[0].blocked_by, []);

    let events = fake
        .events
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].event_kind, HubEventKind::IssueUpdated);
    assert_eq!(events[0].summary, "Ready: api#4 closed");
}

/// GitHub's open list only drops a pull request that ended: how it ended is asked for once, for
/// all that went, and said in the bell. Not told, the event says that it may be either. One that is
/// open after all stays.
#[test]
fn a_pull_request_gone_from_the_list_is_said_merged_or_closed_as_github_tells() {
    let fake = Fake::new("hub-ended");
    monitor(&fake);
    lock(&fake.hub.inner).repos[0].selected = true;
    let pull = |number: u64| {
        format!(
            r#"{{"number":{number},"title":"Fix","url":"https://github.com/o/r/pull/{number}","headRefOid":"abc","updatedAt":"2026-12-01T00:00:00Z"}}"#
        )
    };
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", "[]", "", 0);
    fake.answer(
        "prs",
        &format!("[{}]", [5, 6, 7, 8].map(pull).join(",")),
        "",
        0,
    );
    fake.sync(true);

    let asked = |fake: &Fake| {
        let calls = fake.calls();
        let ends = calls.iter().filter(|call| call.contains("p5: pullRequest"));

        ends.count()
    };
    assert_eq!(asked(&fake), 0, "none went");

    let reply = r#"{"data":{"repository":{"p5":{"state":"MERGED"},"p6":{"state":"CLOSED"},"p7":null,"p8":{"state":"OPEN"}}},"errors":[{}]}"#;
    fake.answer("graphql", reply, "", 1);
    fake.answer("prs", "[]", "", 0);
    let left = fake.sync(true).items;
    assert_eq!(asked(&fake), 1);
    assert_eq!(left.iter().map(|item| item.number).collect::<Vec<_>>(), [8]);

    let mut said: Vec<(u64, String)> = lock(&fake.hub.inner)
        .events
        .all()
        .into_iter()
        .map(|event| (event.number, event.summary))
        .collect();
    said.sort();
    assert_eq!(
        said,
        [
            (5, "PR merged".to_owned()),
            (6, "PR closed without merging".to_owned()),
            (7, "PR closed or merged".to_owned()),
        ]
    );

    // Another window's fetch, taken from the cache, does not say how one ended: asked here too.
    fake.answer(
        "graphql",
        r#"{"data":{"repository":{"p8":{"state":"MERGED"}}}}"#,
        "",
        0,
    );
    autopilot_at_a_minute(&fake, 120);
    other_window_fetched(&fake, &[], 5);
    let lists = count_calls(&fake, "pr list");
    fake.sync(false);
    assert_eq!(count_calls(&fake, "pr list"), lists, "taken from the cache");
    assert!(
        lock(&fake.hub.inner)
            .events
            .all()
            .iter()
            .any(|event| (event.number, event.summary.as_str()) == (8, "PR merged"))
    );
}

/// Pull request 5, the engineer's own, changed at two, with a comment of one o'clock.
fn commented_on(fake: &Fake) {
    let changed = one_pr(true).replace("2026-12-01T00:00:00Z", "2026-12-01T02:00:00Z");
    fake.answer("prs", &changed, "", 0);
    fake.answer(
        "graphql",
        r#"{"data":{"repository":{"p5":{"viewerDidAuthor":true,"comments":{"nodes":[
            {"createdAt":"2026-12-01T01:00:00Z","body":"Why?","author":{"login":"ann"}}
        ]},"reviews":{"nodes":[]},"reviewThreads":{"nodes":[]}}}}}"#,
        "",
        0,
    );
}

/// Comments written just before a pull request ended are told with it, once, whether it ended on
/// GitHub or was merged here: no later fetch has it.
#[test]
fn the_last_comments_on_a_pull_request_are_told_as_it_ends() {
    let ended = |fake: &Fake| {
        let words = r#""viewerDidAuthor":true,"comments":{"nodes":[
            {"createdAt":"2026-11-30T01:00:00Z","body":"Old","author":{"login":"ann"}},
            {"createdAt":"2026-12-01T01:00:00Z","body":"Why?","author":{"login":"ann"}}
        ]},"reviews":{"nodes":[]},"reviewThreads":{"nodes":[]}"#;
        let reply = format!(r#"{{"data":{{"repository":{{"p5":{{"state":"MERGED",{words}}}}}}}}}"#);
        fake.answer("graphql", &reply, "", 0);
        fake.answer("prs", "[]", "", 0);
    };
    let said = |fake: &Fake| {
        let feed = lock(&fake.hub.inner).events.all();

        feed.into_iter()
            .map(|event| event.summary)
            .collect::<Vec<_>>()
    };
    let why = "@ann commented: \u{201c}Why?\u{201d}";

    let there = watching_a_draft("hub-last-words");
    ended(&there);
    there.sync(true);
    let mut told = said(&there);
    told.sort();
    assert_eq!(told, [why, "PR merged"]);
    there.sync(true);
    assert_eq!(said(&there).len(), 2);

    // Merged here, only the comment is news. Until GitHub can be asked it is owed.
    let here = watching_a_draft("hub-last-words-here");
    here.hub
        .prune_merged_pr(Path::new(&here.repo), Some(5), &[], false);
    here.answer("prs", "[]", "", 0);
    here.answer("graphql", "", "offline", 1);
    here.sync(true);
    assert_eq!(said(&here), [""; 0]);
    ended(&here);
    here.sync(true);
    assert_eq!(said(&here), [why]);
    here.sync(true);
    assert_eq!(said(&here).len(), 1);

    // Of a reply that lacks a part, how it ended is told, and the words at the next fetch.
    let part = watching_a_draft("hub-last-words-part");
    part.answer("prs", "[]", "", 0);
    let reply = r#"{"data":{"repository":{"p5":{"state":"MERGED","comments":null}}}}"#;
    part.answer("graphql", reply, "", 0);
    part.sync(true);
    assert_eq!(said(&part), ["PR merged"]);
    ended(&part);
    part.sync(true);
    let mut told = said(&part);
    told.sort();
    assert_eq!(told, [why, "PR merged"]);
    part.sync(true);
    assert_eq!(said(&part).len(), 2);
}

/// The comments one fetch finds are one entry in their own words, which the next does not repeat.
#[test]
fn comments_on_ones_own_pull_request_are_told_once() {
    let fake = watching_a_draft("hub-comments");
    commented_on(&fake);
    fake.sync(true);
    assert_eq!(raised(&fake), [HubEventKind::PrCommented]);
    let feed = lock(&fake.hub.inner).events.all();
    assert_eq!(feed[0].summary, "@ann commented: \u{201c}Why?\u{201d}");

    let asked = count_calls(&fake, "api graphql");
    fake.sync(true);
    assert_eq!(
        count_calls(&fake, "api graphql"),
        asked + 1,
        "not of its comments"
    );
    assert_eq!(lock(&fake.hub.inner).events.all().len(), 1);
}

/// A review that asks for changes is one entry, with its words: the urgent one.
#[test]
fn a_review_that_decides_is_told_once_with_its_words() {
    let fake = watching_a_draft("hub-verdict");
    let decided = one_pr(true)
        .replace("2026-12-01T00:00:00Z", "2026-12-01T02:00:00Z")
        .replace(
            r#""number":5"#,
            r#""number":5,"reviewDecision":"CHANGES_REQUESTED""#,
        );
    fake.answer("prs", &decided, "", 0);
    fake.answer(
        "graphql",
        r#"{"data":{"repository":{"p5":{"viewerDidAuthor":true,"comments":{"nodes":[]},
            "reviews":{"nodes":[{"submittedAt":"2026-12-01T01:00:00Z","state":"CHANGES_REQUESTED",
            "authorCanPushToRepository":true,"body":"Round it","author":{"login":"ann"}}]},"reviewThreads":{"nodes":[]}}}}}"#,
        "",
        0,
    );
    fake.sync(true);

    assert_eq!(raised(&fake), [HubEventKind::PrChangesRequested]);
    let feed = lock(&fake.hub.inner).events.all();
    assert_eq!(
        feed[0].summary,
        "@ann asked for changes: \u{201c}Round it\u{201d}"
    );
}

/// What was said while the repository was not selected is no news, at the next fetch or later.
#[test]
fn comments_made_while_a_repository_was_not_selected_are_never_told() {
    let fake = watching_a_draft("hub-comments-unwatched");
    lock(&fake.hub.inner)
        .by_path
        .get_mut(&fake.repo)
        .unwrap()
        .unwatched = true;
    commented_on(&fake);
    fake.sync(true);
    fake.sync(true);

    assert_eq!(lock(&fake.hub.inner).events.all(), []);
}

/// Another window's fetch that is behind on the comments neither tells them again nor makes this
/// one read them again.
#[test]
fn a_fetch_of_another_window_that_is_behind_does_not_undo_what_was_told() {
    let fake = watching_a_draft("hub-comments-adopted");
    let behind = fake.hub.find_item(&fake.repo, WorkKind::PullRequest, 5);
    commented_on(&fake);
    fake.sync(true);
    let told = fake.hub.find_item(&fake.repo, WorkKind::PullRequest, 5);

    autopilot_at_a_minute(&fake, 120);
    other_window_fetched(&fake, &[behind.unwrap()], 5);
    let lists = count_calls(&fake, "pr list");
    fake.sync(false);

    assert_eq!(count_calls(&fake, "pr list"), lists, "taken from the cache");
    let held = fake.hub.find_item(&fake.repo, WorkKind::PullRequest, 5);
    assert_eq!(held.unwrap().talk, told.unwrap().talk);
    assert_eq!(lock(&fake.hub.inner).events.all().len(), 1);
}

#[test]
fn how_a_pull_request_ended_is_not_asked_for_a_repository_that_raises_no_events() {
    let fake = watching_a_draft("hub-ended-unselected");
    lock(&fake.hub.inner).repos[0].selected = false;
    fake.answer("prs", "[]", "", 0);

    assert_eq!(fake.sync(true).items.len(), 0);
    assert_eq!(count_calls(&fake, "api graphql"), 1, "the first sync's own");
}

/// What is merged or closed here leaves the snapshot at once: a list GitHub cut short is no
/// whole one for that, or an old pull request past its end would be said opened, or closed.
#[test]
fn a_merge_made_here_says_nothing_of_old_pull_requests_past_a_cut_list() {
    let fake = Fake::new("hub-merged-of-many");
    monitor(&fake);
    lock(&fake.hub.inner).repos[0].selected = true;
    fake.answer("api", "HTTP/2.0 200 OK\n\n[]", "", 0);
    fake.answer("issues", "[]", "", 0);

    // Newest first, as `gh` lists them; a pull request's number tells its age.
    let list = |numbers: &[u64]| {
        let pull = |number: &u64| {
            format!(
                r#"{{"number":{number},"title":"Fix","url":"https://github.com/o/r/pull/{number}","headRefOid":"abc","createdAt":"2026-12-01T{:02}:{:02}:00Z","updatedAt":"2026-12-02T00:00:00Z"}}"#,
                number / 60,
                number % 60
            )
        };
        let pulls: Vec<String> = numbers.iter().map(pull).collect();

        fake.answer("prs", &format!("[{}]", pulls.join(",")), "", 0);
        fake.sync(true);
    };
    let said = || {
        let events = lock(&fake.hub.inner).events.all();

        events.into_iter().map(|e| e.number).collect::<Vec<_>>()
    };
    let merge = |number| {
        let mut inner = lock(&fake.hub.inner);
        let state = inner.by_path.values_mut().next().unwrap();
        state.record_closed(WorkKind::PullRequest, number);
    };

    // #50 to #150 are listed, and #49 is past the end.
    let full: Vec<u64> = (50..=150).rev().collect();
    list(&full);

    // Merged here: the next list has #49 in its place, which is not opened.
    merge(150);
    list(&(49..=149).rev().collect::<Vec<_>>());
    assert_eq!(said(), [0u64; 0]);

    // #151 opens as #149 is merged here, and GitHub's list still has #149: #49 is pushed past
    // its end, and is not gone.
    merge(149);
    list(
        &std::iter::once(151)
            .chain((51..=149).rev())
            .chain([50])
            .collect::<Vec<_>>(),
    );
    assert_eq!(said(), [151]);

    // The page is told the list is cut, though it holds 100.
    let shown = &fake.hub.view().repos[0];
    assert_eq!(
        (shown.open_prs, shown.cut_lists.as_slice()),
        (100, [WorkKind::PullRequest].as_slice())
    );

    // A restart, or another window, reads from the cache where the list was cut.
    let cached = || load_repo_cache(&Repo::open(Path::new(&fake.repo)).unwrap()).unwrap();
    assert_eq!(cached().items.len(), 100);
    {
        let mut inner = lock(&fake.hub.inner);
        let state = inner.by_path.values_mut().next().unwrap();
        let cut = std::mem::take(&mut state.list_cut);
        *state = RepoSyncState::from_cache(cached(), true);
        assert_eq!(state.list_cut, cut);
    }
    let Some(SyncFetch::Updated { cut, .. }) =
        adopt_cache(&Repo::open(Path::new(&fake.repo)).unwrap(), None, 3600)
    else {
        panic!("the fetch just made is fresh");
    };
    assert!(!cut.is_whole(WorkKind::PullRequest));
}

#[test]
fn an_issue_missing_from_a_cut_list_is_not_known_closed_after_others_close_here() {
    let hub = super::tests::test_manager();
    let issues = |count: u64| -> Vec<HubItem> {
        (1..=count)
            .map(|number| {
                let issue = super::tests::sample_issue(number + 1000, "t", &[]);

                evaluate_issue("/r", "r", issue, Vec::new(), &[])
            })
            .collect()
    };
    let limit = github::LIST_LIMIT as u64;

    hub.seed_snapshot("/r", issues(limit + 1));
    for number in [1001, 1002, 1003] {
        let mut inner = lock(&hub.inner);
        let state = inner.by_path.get_mut("/r").unwrap();
        state.record_closed(WorkKind::Issue, number);
    }
    assert!(!hub.is_issue_closed(Path::new("/r"), 5));

    // The issues share one creation time, so any missing may be past the end; one closed here
    // is gone all the same.
    let issue = |number| {
        let issue = super::tests::sample_issue(number, "t", &[]);

        evaluate_issue("/r", "r", issue, Vec::new(), &[])
    };
    assert!(hub.may_be_past_the_end("/r", &issue(5)));
    assert!(!hub.may_be_past_the_end("/r", &issue(1001)));

    hub.seed_snapshot("/r", issues(limit));
    assert!(hub.is_issue_closed(Path::new("/r"), 5), "a whole list");
    assert!(!hub.is_issue_closed(Path::new("/r"), 1001), "listed");
}

#[test]
fn the_engineers_own_review_stands_until_github_is_read_after_it() {
    use crate::github::PrReviewVerdict::{self, Approve, RequestChanges};

    let pull = |said: Option<(PrReviewVerdict, u64)>, head: &str| {
        let mut item = events::tests::make_pr(7, head);
        item.own_review = said.map(|(verdict, at)| OwnReview {
            head_oid: head.to_owned(),
            verdict,
            at,
        });

        item
    };
    let kept = |prev: HubItem, fetched: HubItem, read_at| {
        let mut items = [fetched];
        cache::keep_own_reviews(&[prev], &mut items, read_at);

        items[0].own_review.as_ref().map(|own| own.verdict)
    };
    let approved = || pull(Some((Approve, 100)), "a");
    assert_eq!(kept(approved(), pull(None, "a"), 90), Some(Approve));
    assert_eq!(kept(approved(), pull(None, "a"), 101), None);
    // Of an earlier commit it stays known, for the page to say so.
    assert_eq!(kept(approved(), pull(None, "b"), 90), Some(Approve));

    // GitHub has it too, however long ago it was posted.
    assert_eq!(kept(pull(None, "a"), approved(), 101), Some(Approve));

    // Asked for a review they gave since GitHub was read, a comment too, which is no `own_review`;
    // asked again after it, they are.
    for (read_at, asked) in [(90, false), (100, false), (101, true)] {
        let mut items = [pull(None, "a"), pull(None, "a")];
        items[1].number = 8;
        for item in &mut items {
            item.review_asked = Some(true);
        }
        let mut reviewed = vec![(7, 100)];
        cache::end_requests(&mut reviewed, &mut items, read_at);
        assert_eq!(items[0].review_asked, Some(asked), "read at {read_at}");
        assert_eq!(items[1].review_asked, Some(true), "reviewed by nobody here");
        assert_eq!(reviewed.is_empty(), asked);
    }

    // Not read for its requests: of a new one a request found next is news, of an old one not.
    let mut items = [pull(None, "a"), pull(None, "a")];
    items[1].number = 8;
    cache::await_requests(&[pull(None, "a")], &events::ListCut::default(), &mut items);
    assert_eq!(items.map(|item| item.review_asked), [None, Some(false)]);

    // Taken from another window's cache, the older word gives way to the newer.
    let asked = pull(Some((RequestChanges, 110)), "a");
    assert_eq!(kept(asked, approved(), 90), Some(RequestChanges));
}
