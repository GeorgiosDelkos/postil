//! Keeping the disk in bounds (`run/room.rs`): the cap on worktrees and the free-space floor,
//! met by evicting idle threads, an evicted thread made again by its next run, and the sweep
//! of worktrees no thread names when a project opens.

use super::threads::{end, thread, written};
use super::*;
use crate::run::{FLOOR, TestDisk};

/// The worktree of thread `id`.
fn worktree(site: &Site, id: &str) -> PathBuf {
    PathBuf::from(thread(site, id)["path"].as_str().unwrap())
}

/// Sends the follow-up "more" to run `of`, as the page does.
fn follow(site: &Site, of: &str) -> (StatusCode, String) {
    let body = serde_json::json!({ "of": of, "text": "more" }).to_string();
    post(site, &format!("{RUN}/follow"), &body)
}

/// Adds note `body` on `a.txt`, sends it as `note`, and waits for its run `id` to end well.
fn send_ended(site: &Site, nudges: &mpsc::Receiver<()>, note: &str, id: &str) {
    post_note(site, "a.txt", 1, 1, note);

    let ids = get_json(site, NOTES)["notes"].as_array().unwrap().len();
    let (status, body) = send(site, &[&format!("N{ids}")]);
    assert_eq!(status, StatusCode::OK, "{body}");

    let run = wait_for_run(site, nudges, id);
    assert_eq!(run["status"], "ended", "{run}");
}

/// The error a failed run recorded.
fn failure(run: &serde_json::Value) -> String {
    run["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "failed")
        .unwrap_or_else(|| panic!("no failure in {run}"))["error"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn over_the_cap_an_idle_thread_is_evicted_and_its_follow_up_makes_it_again() {
    let (repo, site, nudges, first) = written("room-cap");
    site.runner().unwrap().set_test_disk(TestDisk {
        max_worktrees: Some(1),
        ..TestDisk::default()
    });

    let porcelain = git_out(&repo.root, &["worktree", "list", "--porcelain"]);
    assert!(
        porcelain.contains("locked Postil's worktree"),
        "git keeps it from `worktree remove` and `prune`: {porcelain}"
    );

    send_ended(&site, &nudges, "two", "R2");

    let evicted = thread(&site, "R1");
    assert_eq!(evicted["state"], "evicted", "{evicted}");
    assert!(!first.exists());
    assert!(
        !git_out(&repo.root, &["worktree", "list"]).contains("/r1"),
        "git forgot it"
    );

    let branch = evicted["branch"].as_str().unwrap();
    assert_eq!(git_out(&repo.root, &["branch", "--list", branch]), branch);

    // R2 is idle now, and goes for R1's worktree, made again from R1's branch.
    let second = worktree(&site, "R2");
    let (status, body) = follow(&site, "R1");
    assert_eq!(status, StatusCode::OK, "{body}");

    let run = wait_for_run(&site, &nudges, "R3");
    assert_eq!(run["status"], "ended", "{run}");

    // Its changes view starts at the branch's commit the worktree was made at.
    let tip = git_out(&first, &["rev-parse", "HEAD"]);
    assert!(
        run["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["point"] == "before" && entry["tree"] == tip.as_str()),
        "{run}"
    );
    assert_eq!(thread(&site, "R1")["state"], "open");
    assert_eq!(thread(&site, "R2")["state"], "evicted");
    assert!(!second.exists());
    assert!(
        git_out(&first, &["log", "--format=%s"]).contains("Postil R1: notes N1"),
        "made from the branch, not the fork"
    );
    assert_eq!(git_out(&first, &["branch", "--show-current"]), branch);

    // An evicted thread's changes are on its branch: Apply needs no worktree.
    let (status, body) = end(&site, "apply", "R2");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        fs::read_to_string(repo.root.join("new.txt")).unwrap(),
        "new\n"
    );
    assert_eq!(thread(&site, "R2")["state"], "applied");
}

#[test]
fn a_follow_up_in_a_thread_another_window_evicted_makes_its_worktree_again() {
    // Window A ran R1 and keeps its agent.
    let (repo, a, a_nudges, first) = written("room-two-windows");
    // Window B, over a cap of 1, evicts R1, which A's agent cannot see.
    let (b, b_nudges) = run_site(&repo, "writes");
    b.runner().unwrap().set_test_disk(TestDisk {
        max_worktrees: Some(1),
        ..TestDisk::default()
    });
    send_ended(&b, &b_nudges, "two", "R2");
    assert!(!first.exists());

    assert_eq!(follow(&a, "R1").0, StatusCode::OK);

    let run = wait_for_run(&a, &a_nudges, "R3");

    // A fresh agent, in a worktree made again; A's kept one would work in the deleted folder.
    assert_eq!(run["status"], "ended", "{run}");
    assert!(first.is_dir(), "made again");
    assert_eq!(thread(&a, "R1")["state"], "open");

    let prompt = run["prompt"].as_str().unwrap();
    assert!(
        prompt.contains("R1 was asked")
            && prompt.ends_with(&format!(
                "now asks:\n\nmore\n\n{}",
                crate::report::ASK_AGAIN
            )),
        "the fresh agent is told the thread so far: {prompt}"
    );
}

#[test]
fn the_idle_thread_whose_latest_run_is_oldest_is_evicted_first() {
    let (_repo, site, nudges, first) = written("room-order");
    send_ended(&site, &nudges, "two", "R2");

    // R1's follow-up makes R2's run the older of the two.
    assert_eq!(follow(&site, "R1").0, StatusCode::OK);
    wait_for_run(&site, &nudges, "R3");
    site.runner().unwrap().set_test_disk(TestDisk {
        max_worktrees: Some(2),
        ..TestDisk::default()
    });

    send_ended(&site, &nudges, "three", "R4");

    assert_eq!(thread(&site, "R2")["state"], "evicted");
    assert_eq!(thread(&site, "R1")["state"], "open");
    assert!(first.is_dir());
}

#[test]
fn a_thread_with_work_not_committed_is_kept_and_a_send_past_the_cap_is_refused() {
    let (repo, site, nudges, first) = written("room-kept");
    site.runner().unwrap().set_test_disk(TestDisk {
        max_worktrees: Some(1),
        ..TestDisk::default()
    });
    fs::write(first.join("mine.txt"), "mine\n").unwrap();
    post_note(&site, "a.txt", 1, 1, "two");

    send(&site, &["N2"]);

    let failed = wait_for(&site, &nudges, "failed");

    let error = failure(&failed);
    assert!(
        error.contains("has 1 worktrees")
            && error.contains("kept: R1 (")
            && error.contains("mine.txt"),
        "{error}"
    );
    assert_eq!(
        fs::read_to_string(first.join("mine.txt")).unwrap(),
        "mine\n"
    );
    assert_eq!(thread(&site, "R1")["state"], "open");
    assert_eq!(
        get(&site, "postil://localhost/api/thread?id=R2"),
        (StatusCode::OK, "null".to_owned()),
        "a new thread whose worktree was not made leaves no thread"
    );
    assert!(!repo.root.join(".git/postil/threads/R2.lock").exists());
}

/// What only the worktree of thread `id` holds, as the page reads it.
pub(super) fn only_here(site: &Site, id: &str) -> serde_json::Value {
    get_json(
        site,
        &format!("postil://localhost/api/thread/only-here?id={id}"),
    )
}

/// What git ignores and is nowhere else keeps a worktree from being freed for room, by name; the
/// thread's page names it, and the engineer's Discard deletes it with the rest.
#[test]
fn a_worktree_with_an_ignored_file_that_is_nowhere_else_is_not_evicted() {
    let repo = TempRepo::new("room-only-here");
    repo.write(".gitignore", "target/\n.env\nshared.env\n");
    repo.write("a.txt", "a\n");
    repo.write("shared.env", "A=1\n");
    repo.write("target/app", "built\n");
    let (site, nudges) = run_site(&repo, "writes");
    send_ended(&site, &nudges, "one", "R1");

    // Built output, and a copy of the engineer's own file, are nothing to lose.
    let first = worktree(&site, "R1");
    fs::write(first.join("shared.env"), "A=1\n").unwrap();
    assert_eq!(only_here(&site, "R1"), serde_json::json!([]));

    // Named by what is ignored, not by the folder that holds only that.
    fs::create_dir_all(first.join("sub/target")).unwrap();
    fs::create_dir(repo.root.join("sub")).unwrap();
    fs::write(first.join("sub/.env"), "KEY=ours\n").unwrap();
    fs::write(first.join(".env"), "KEY=mine\n").unwrap();
    assert_eq!(
        only_here(&site, "R1"),
        serde_json::json!([".env", "sub/.env"])
    );

    site.runner().unwrap().set_test_disk(TestDisk {
        max_worktrees: Some(1),
        ..TestDisk::default()
    });
    post_note(&site, "a.txt", 1, 1, "two");
    send(&site, &["N2"]);
    let error = failure(&wait_for(&site, &nudges, "failed"));
    assert!(
        error.contains("nowhere else: .env, sub/.env (copy out"),
        "{error}"
    );
    assert_eq!(thread(&site, "R1")["state"], "open");
    assert!(first.join(".env").exists());

    // Told by name first, whichever button it was; asked again, it goes.
    let delete = |seen: &[&str]| {
        let body = serde_json::json!({ "id": "R1", "seen": seen }).to_string();
        post(&site, "postil://localhost/api/work/delete", &body)
    };
    for (status, body) in [
        end(&site, "discard", "R1"),
        end(&site, "apply", "R1"),
        delete(&[]),
        // Told of one, and the other is new since.
        delete(&["sub/.env"]),
    ] {
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(body.contains("nowhere else: .env, sub/.env"), "{body}");
    }
    assert!(first.join(".env").exists());
    let (status, body) = delete(&[".env", "sub/.env"]);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!first.exists());
}

/// A folder cloned from the engineer's tree is nothing to lose; one of the same name the agent
/// made is, and neither the lack of room nor the sweep takes it.
#[test]
fn a_folder_the_engineer_s_tree_has_too_counts_only_when_it_was_cloned_from_there() {
    let repo = TempRepo::new("room-same-name");
    repo.write(".gitignore", "target/\ndata/\nmine/\n");
    repo.write("a.txt", "a\n");
    repo.write("data/seed", "1\n");
    let (site, nudges) = run_site(&repo, "writes");
    send_ended(&site, &nudges, "one", "R1");

    let first = worktree(&site, "R1");
    assert!(first.join("data/seed").is_file(), "cloned");
    // The engineer's tree has one since, which the thread's was not cloned from.
    repo.write("mine/other", "theirs\n");
    fs::create_dir_all(first.join("target")).unwrap();
    fs::create_dir(first.join("mine")).unwrap();
    fs::write(first.join("mine/notes"), "kept\n").unwrap();
    assert_eq!(only_here(&site, "R1"), serde_json::json!(["mine/"]));

    let opened = crate::repo::Repo::open(&repo.root).unwrap();
    let home = first.ancestors().nth(3).unwrap().to_path_buf();
    let record = crate::thread::find(&opened, "R1").unwrap().unwrap();
    for trashed in crate::thread::trash_build_folders(&opened, &home, &record).unwrap() {
        trashed.delete_now();
    }
    assert!(!first.join("target").exists() && !first.join("data").exists());
    // Its clone gone, one of that name is the agent's.
    fs::create_dir(first.join("data")).unwrap();
    fs::write(first.join("data/new"), "2\n").unwrap();
    assert_eq!(
        only_here(&site, "R1"),
        serde_json::json!(["data/", "mine/"])
    );
    fs::remove_dir_all(first.join("data")).unwrap();
    assert!(first.join("mine/notes").is_file());

    // Deleting another note leaves the thread its log and its worktree.
    let added = post_note(&site, "a.txt", 1, 1, "unrelated");
    let ids: Vec<String> = added["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|note| note["id"].as_str().unwrap().to_owned())
        .collect();
    let (status, body) = delete(&site, &format!("{NOTES}?id={}", ids.last().unwrap()));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(first.join("mine/notes").is_file());

    drop(site);
    let threads = repo.root.join(".git/postil/threads.json");
    fs::write(&threads, r#"{"version": 6, "threads": []}"#).unwrap();
    crate::thread::sweep(&opened, &home).unwrap();
    assert!(first.join("mine/notes").is_file(), "no thread names it");

    fs::remove_dir_all(first.join("mine")).unwrap();
    crate::thread::sweep(&opened, &home).unwrap();
    assert!(!first.exists());
}

/// A submodule's ignored files are its worktree's alone, and so is a commit made there until the
/// engineer's own copy has it, for a thread and for a worktree no thread names.
#[test]
fn a_submodule_s_ignored_files_and_new_commits_keep_its_worktree() {
    let (repo, site, _nudges, first) = written("room-submodule");
    let as_someone = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    let commit = |dir: &Path| {
        let args = [&as_someone[..], &["commit", "--quiet", "-m", "more"]].concat();
        git_out(dir, &args);
    };

    // As a turn that made a repository there leaves it: a gitlink, with no `.gitmodules`.
    let sub = first.join("sub");
    git_out(&first, &["init", "--quiet", "sub"]);
    fs::write(sub.join(".gitignore"), ".env\n").unwrap();
    git_out(&sub, &["add", "."]);
    commit(&sub);
    let made = git_out(&sub, &["rev-parse", "HEAD"]);
    let gitlink = format!("160000,{},sub", made.trim());
    git_out(&first, &["update-index", "--add", "--cacheinfo", &gitlink]);
    commit(&first);
    fs::write(sub.join(".env"), "KEY=mine\n").unwrap();
    let commits = "commits in the submodule sub";
    assert_eq!(
        only_here(&site, "R1"),
        serde_json::json!(["sub/.env", commits])
    );

    let (theirs, home) = (repo.root.join("sub"), first.ancestors().nth(3).unwrap());
    let (from, to) = (sub.to_str().unwrap(), theirs.to_str().unwrap());
    git_out(&repo.root, &["clone", "--quiet", from, to]);
    assert_eq!(only_here(&site, "R1"), serde_json::json!(["sub/.env"]));

    // No thread names it: what is in the submodule is neither read nor known to be elsewhere.
    drop(site);
    let threads = repo.root.join(".git/postil/threads.json");
    fs::write(&threads, r#"{"version": 6, "threads": []}"#).unwrap();
    let opened = crate::repo::Repo::open(&repo.root).unwrap();
    crate::thread::sweep(&opened, home).unwrap();
    assert!(sub.join(".env").is_file());
}

#[test]
fn short_of_space_an_idle_thread_loses_its_build_folders_then_its_worktree() {
    let repo = TempRepo::new("room-floor");
    repo.write(".gitignore", "target/\n");
    repo.write("a.txt", "a\n");
    fs::create_dir_all(repo.root.join("target/debug")).unwrap();
    repo.write("target/debug/app", "built\n");
    let (site, nudges) = run_site(&repo, "writes");
    send_ended(&site, &nudges, "one", "R1");

    let first = worktree(&site, "R1");
    let built = first.join("target");
    assert!(built.is_dir(), "cloned into the worktree");

    let runner = site.runner().unwrap();

    // Short of space until R1's build folder is gone.
    let watched = built.clone();
    runner.set_test_disk(TestDisk {
        free_space: Some(Box::new(
            move || {
                if watched.exists() { FLOOR - 1 } else { FLOOR }
            },
        )),
        ..TestDisk::default()
    });

    send_ended(&site, &nudges, "two", "R2");

    assert!(!built.exists());

    let trash: Vec<_> = fs::read_dir(repo.home().join("trash"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(trash.is_empty(), "deleted, not only moved: {trash:?}");
    assert!(first.join("a.txt").is_file(), "the worktree stays");
    assert_eq!(thread(&site, "R1")["state"], "open");

    // Short whatever goes: every idle thread is evicted, then the run is refused.
    let second = worktree(&site, "R2");

    runner.set_test_disk(TestDisk {
        free_space: Some(Box::new(|| FLOOR - 1)),
        ..TestDisk::default()
    });
    post_note(&site, "a.txt", 1, 1, "three");
    send(&site, &["N3"]);

    let failed = wait_for(&site, &nudges, "failed");

    let error = failure(&failed);
    assert!(
        error.contains("19 GB is free") && error.contains("under the 20 GB"),
        "{error}"
    );
    assert!(!first.exists());
    assert!(!second.exists());
    assert_eq!(thread(&site, "R1")["state"], "evicted");
    assert_eq!(thread(&site, "R2")["state"], "evicted");
}

#[test]
fn short_of_space_a_thread_with_work_not_committed_keeps_its_build_folders_and_is_named() {
    let (_repo, site, nudges, first) = written("room-floor-kept");
    fs::create_dir_all(first.join("target")).unwrap();
    fs::write(first.join("target/app"), "built\n").unwrap();
    fs::write(first.join("mine.txt"), "mine\n").unwrap();
    site.runner().unwrap().set_test_disk(TestDisk {
        free_space: Some(Box::new(|| FLOOR - 1)),
        ..TestDisk::default()
    });
    post_note(&site, "a.txt", 1, 1, "two");

    send(&site, &["N2"]);

    let failed = wait_for(&site, &nudges, "failed");

    let error = failure(&failed);
    assert!(
        error.contains("under the 20 GB")
            && error.contains("kept: R1 (")
            && error.contains("mine.txt"),
        "{error}"
    );
    assert_eq!(
        fs::read_to_string(first.join("mine.txt")).unwrap(),
        "mine\n"
    );
    assert!(
        first.join("target/app").is_file(),
        "nothing of a thread that is kept is deleted"
    );
    assert_eq!(thread(&site, "R1")["state"], "open");
}

#[test]
fn a_run_in_a_worktree_on_disk_evicts_nothing_under_the_floor() {
    let (_repo, site, nudges, first) = written("room-made-floor");
    send_ended(&site, &nudges, "two", "R2");
    site.runner().unwrap().set_test_disk(TestDisk {
        free_space: Some(Box::new(|| FLOOR - 1)),
        ..TestDisk::default()
    });

    // R2's follow-up makes no worktree, so it takes none of R1's space.
    assert_eq!(follow(&site, "R2").0, StatusCode::OK);

    let run = wait_for_run(&site, &nudges, "R3");

    assert_eq!(run["status"], "ended", "{run}");
    assert_eq!(thread(&site, "R1")["state"], "open");
    assert!(first.is_dir());
}

#[test]
fn an_evicted_thread_whose_worktree_cannot_be_made_again_stays_evicted() {
    let (repo, site, nudges, _first) = written("room-remake-fails");
    site.runner().unwrap().set_test_disk(TestDisk {
        max_worktrees: Some(1),
        ..TestDisk::default()
    });
    send_ended(&site, &nudges, "two", "R2");

    let branch = thread(&site, "R1")["branch"].as_str().unwrap().to_owned();
    // Checked out in the engineer's tree: git makes no worktree on it.
    repo.git(&["checkout", "--quiet", &branch]);

    assert_eq!(follow(&site, "R1").0, StatusCode::OK);

    let run = wait_for_run(&site, &nudges, "R3");

    assert_eq!(run["status"], "failed", "{run}");
    assert!(failure(&run).contains("already"), "{run}");
    assert_eq!(thread(&site, "R1")["state"], "evicted");
}

#[test]
fn apply_on_an_evicted_thread_takes_the_engineer_s_commit_on_its_branch() {
    let (repo, site, nudges, first) = written("room-apply-commit");
    // The engineer's own commit in the worktree, past Postil's last.
    fs::write(first.join("mine.txt"), "mine\n").unwrap();
    git_out(&first, &["add", "mine.txt"]);
    git_out(&first, &["commit", "--quiet", "--message", "mine"]);
    site.runner().unwrap().set_test_disk(TestDisk {
        max_worktrees: Some(1),
        ..TestDisk::default()
    });
    send_ended(&site, &nudges, "two", "R2");
    assert_eq!(thread(&site, "R1")["state"], "evicted");

    let (status, body) = end(&site, "apply", "R1");

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        fs::read_to_string(repo.root.join("mine.txt")).unwrap(),
        "mine\n"
    );
}

#[test]
fn a_thread_marked_evicted_whose_worktree_is_still_there_takes_it_back() {
    let (repo, site, nudges, worktree) = written("room-evict-cut-short");
    // An eviction cut short after the thread was marked, before its worktree was freed.
    let file = repo.root.join(".git/postil/threads.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record["threads"][0]["state"] = "evicted".into();
    fs::write(&file, record.to_string()).unwrap();
    fs::write(worktree.join("kept.txt"), "kept\n").unwrap();

    assert_eq!(follow(&site, "R1").0, StatusCode::OK);

    let run = wait_for_run(&site, &nudges, "R2");
    assert_eq!(run["status"], "ended", "{run}");
    assert_eq!(thread(&site, "R1")["state"], "open");
    assert_eq!(
        fs::read_to_string(worktree.join("kept.txt")).unwrap(),
        "kept\n",
        "the worktree as it was, not made again"
    );

    // Taken back as open, the agent this window kept goes on: no thread so far retold.
    let prompt = run["prompt"].as_str().unwrap();
    assert!(!prompt.contains("R1 was asked"), "{prompt}");
}

/// An eviction marks the thread evicted, then checks and moves its worktree, all under the
/// thread's lock. A follow-up that comes in between is refused for the lock, and must leave
/// the record as the eviction wrote it: marked open there, the thread would be left open with
/// no worktree once the eviction moved it.
#[test]
fn a_follow_up_refused_during_an_eviction_leaves_the_thread_marked_evicted() {
    let (repo, site, _nudges, worktree) = written("room-evict-under-way");
    // The eviction, in another window: it holds R1's lock, and has marked the thread.
    let lock = repo.root.join(".git/postil/threads/R1.lock");
    let held = fs::File::create(&lock).unwrap();
    crate::testing::lock_when_free(&held);

    let file = repo.root.join(".git/postil/threads.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record["threads"][0]["state"] = "evicted".into();
    fs::write(&file, record.to_string()).unwrap();

    let (status, body) = follow(&site, "R1");
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let record: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(record["threads"][0]["state"], "evicted", "{record}");
    assert!(worktree.is_dir());
    drop(held);
}

#[test]
fn an_evicted_thread_whose_folder_went_but_not_git_s_record_is_made_again() {
    let (repo, site, nudges, worktree) = written("room-evict-record-left");
    // A free cut short: the folder moved away, git's (locked) record of it left behind.
    let file = repo.root.join(".git/postil/threads.json");
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record["threads"][0]["state"] = "evicted".into();
    fs::write(&file, record.to_string()).unwrap();
    fs::remove_dir_all(&worktree).unwrap();
    assert!(git_out(&repo.root, &["worktree", "list"]).contains("/r1"));

    assert_eq!(follow(&site, "R1").0, StatusCode::OK);

    let run = wait_for_run(&site, &nudges, "R2");
    assert_eq!(run["status"], "ended", "{run}");
    assert!(worktree.is_dir(), "made again");
    assert_eq!(thread(&site, "R1")["state"], "open");
}

#[test]
fn opening_a_project_frees_a_clean_worktree_no_thread_names_and_keeps_one_with_work() {
    let (repo, site, nudges, first) = written("room-sweep");
    send_ended(&site, &nudges, "two", "R2");

    let second = worktree(&site, "R2");
    let branch = thread(&site, "R1")["branch"].as_str().unwrap().to_owned();

    fs::write(second.join("mine.txt"), "mine\n").unwrap();

    // Both threads taken out of the record by hand.
    let record = repo.root.join(".git/postil/threads.json");
    fs::write(&record, r#"{"version": 6, "threads": []}"#).unwrap();
    drop(site);

    // The first in a folder of another id, as one made before a toolchain update changed the
    // hash that names it: swept all the same.
    let group = first.parent().unwrap();
    let name = group.file_name().unwrap().to_str().unwrap();
    let older = group
        .with_file_name(format!("{}-00000000", &name[..name.len() - 9]))
        .join("r1");
    fs::create_dir_all(older.parent().unwrap()).unwrap();

    // Postil locks its worktrees: moving a locked one takes the force twice.
    repo.git(&[
        "worktree",
        "move",
        "--force",
        "--force",
        first.to_str().unwrap(),
        older.to_str().unwrap(),
    ]);

    let first = older;

    let (_site, _nudges) = run_site(&repo, "plain");

    // Freed once git's record of it is gone too, which follows the folder's move.
    let listed = || {
        git_out(&repo.root, &["worktree", "list", "--porcelain"])
            .lines()
            .any(|line| line.ends_with("/r1"))
    };

    let deadline = Instant::now() + WAIT;
    while first.exists() || listed() {
        assert!(Instant::now() < deadline, "{first:?} was not freed");
        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(
        fs::read_to_string(second.join("mine.txt")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        git_out(&repo.root, &["branch", "--list", &branch]),
        branch,
        "the branch is not freed with the folder"
    );
}

/// A thread made by another window, open on a linked worktree of the same repository, is in
/// that worktree's record, not this one's; git's worktree records are shared, so only that
/// record tells it from a folder left behind. The sweep keeps it, and frees it once no
/// working tree names it.
#[test]
fn a_sweep_keeps_a_thread_a_linked_worktree_of_the_repository_records() {
    let (repo, site, _nudges, first) = written("room-sweep-linked");
    let record = repo.root.join(".git/postil/threads.json");
    let threads = fs::read_to_string(&record).unwrap();

    drop(site);
    repo.git(&["worktree", "add", "--detach", "linked"]);
    let linked_record = repo.root.join(".git/worktrees/linked/postil/threads.json");
    fs::create_dir_all(linked_record.parent().unwrap()).unwrap();
    fs::write(&linked_record, threads).unwrap();
    fs::write(&record, r#"{"version": 6, "threads": []}"#).unwrap();

    // `<home>/worktrees/<repo>-<id>/r1`, home and the repository on one volume.
    let home = first.ancestors().nth(3).unwrap();
    let opened = crate::repo::Repo::open(&repo.root).unwrap();

    crate::thread::sweep(&opened, home).unwrap();
    assert!(first.is_dir(), "the linked worktree's thread is kept");

    fs::write(&linked_record, r#"{"version": 6, "threads": []}"#).unwrap();
    crate::thread::sweep(&opened, home).unwrap();
    assert!(!first.exists(), "named by no working tree, it is freed");
}

/// A copy of a thread's work that a check runs in is swept only once no process uses it, with
/// what the check left in it; its thread's worktree stays.
#[test]
fn a_sweep_frees_the_copy_a_crash_left_and_none_in_use() {
    let (repo, _site, _nudges, first) = written("room-sweep-copy");
    let home = first.ancestors().nth(3).unwrap();
    let opened = crate::repo::Repo::open(&repo.root).unwrap();
    let stored = crate::thread::find(&opened, "R1").unwrap().unwrap();

    // A virtual environment names its own place: one in the copy would lead back to the thread.
    fs::write(repo.root.join(".git/info/exclude"), "/env/\n/built/\n").unwrap();
    fs::create_dir(first.join("env")).unwrap();
    fs::write(first.join("env/pyvenv.cfg"), "").unwrap();
    fs::create_dir(first.join("built")).unwrap();

    let copy = crate::thread::Scratch::of(&opened, home, &stored, &stored.tip).unwrap();
    assert_eq!(copy.lacks(), ["env: a Python virtual environment"]);
    assert!(copy.thread().path.join("built").is_dir());
    assert!(!copy.thread().path.join("env").exists());
    let used = copy.thread().path.clone();
    assert_eq!(fs::read_to_string(used.join("new.txt")).unwrap(), "new\n");

    let left = first.with_file_name("r1-check-1-0");
    let path = left.to_str().unwrap();
    repo.git(&["worktree", "add", "--quiet", "--detach", path, &stored.tip]);
    fs::write(left.join("new.txt"), "left\n").unwrap();

    crate::thread::sweep(&opened, home).unwrap();
    assert!(!left.exists(), "nobody uses it");
    assert!(used.is_dir() && first.is_dir());

    drop(copy);
    assert!(!used.exists());
    let locks = fs::read_dir(repo.root.join(".git/postil/copies")).unwrap();
    assert_eq!(locks.count(), 0, "a lock goes with its copy");
    assert!(!git_out(&repo.root, &["worktree", "list"]).contains("-check-"));
}

#[test]
fn a_thread_another_window_is_running_in_is_kept_and_a_send_past_the_cap_is_refused() {
    let (repo, site, nudges, first) = written("room-elsewhere");
    site.runner().unwrap().set_test_disk(TestDisk {
        max_worktrees: Some(1),
        ..TestDisk::default()
    });

    // Another window's run holds R1's lock.
    let lock = repo.root.join(".git/postil/threads/R1.lock");
    fs::create_dir_all(lock.parent().unwrap()).unwrap();

    let held = fs::File::create(&lock).unwrap();
    // The first run let go of it, though a child another test forked may hold it a moment.
    crate::testing::lock_when_free(&held);
    post_note(&site, "a.txt", 1, 1, "two");

    send(&site, &["N2"]);

    let failed = wait_for(&site, &nudges, "failed");
    let error = failure(&failed);
    assert!(
        error.contains("kept: R1 (at work in another run)"),
        "{error}"
    );
    assert!(first.is_dir(), "its worktree is left as it is");
    drop(held);
}

/// A thread whose run goes on in this window is no idle thread: past the cap it is kept,
/// named as at work here, and the send that needed its room is refused.
#[test]
fn a_thread_at_work_in_this_window_is_kept_and_a_send_past_the_cap_is_refused() {
    let repo = TempRepo::new("room-here");
    repo.write("a.txt", "a\n");
    let (site, nudges) = run_site(&repo, "hang");
    site.runner().unwrap().set_test_disk(TestDisk {
        max_worktrees: Some(1),
        ..TestDisk::default()
    });
    post_note(&site, "a.txt", 1, 1, "one");
    send(&site, &["N1"]);
    assert_eq!(wait_for(&site, &nudges, "running")["id"], "R1");

    let first = worktree(&site, "R1");

    post_note(&site, "a.txt", 1, 1, "two");

    send(&site, &["N2"]);

    let failed = wait_for(&site, &nudges, "failed");
    assert_eq!(failed["id"], "R2");

    let error = failure(&failed);
    assert!(
        error.contains("kept: R1 (at work in this window)"),
        "{error}"
    );
    assert!(first.is_dir(), "its worktree is left as it is");
    site.runner().unwrap().close();
}

/// A launch Autopilot holds for the disk makes room as a run would (issue #368): an idle
/// thread loses its build folders, then its worktree, oldest first, and a thread with work
/// Postil did not commit keeps everything; the plan stays queued.
#[test]
fn an_autopilot_disk_hold_frees_idle_threads_and_keeps_work_not_committed() {
    use super::hub::{enable_autopilot, sample_auto_issue, sample_opened_event};

    let repo = TempRepo::new("room-autopilot-hold");
    repo.write(".gitignore", "target/\n");
    repo.write("a.txt", "a\n");
    fs::create_dir_all(repo.root.join("target/debug")).unwrap();
    repo.write("target/debug/app", "built\n");
    let (site, nudges) = run_site(&repo, "writes");
    send_ended(&site, &nudges, "one", "R1");
    send_ended(&site, &nudges, "two", "R2");

    let first = worktree(&site, "R1");
    let second = worktree(&site, "R2");
    fs::write(second.join("mine.txt"), "mine\n").unwrap();

    let built = first.join("target");
    assert!(built.is_dir() && second.join("target").is_dir());

    let runner = site.runner().unwrap();

    // Short of space until R1's build folder is gone.
    let watched = built.clone();
    runner.set_test_disk(TestDisk {
        free_space: Some(Box::new(
            move || {
                if watched.exists() { FLOOR - 1 } else { FLOOR }
            },
        )),
        ..TestDisk::default()
    });
    enable_autopilot(&site, &[]);

    let path = repo.root.to_string_lossy().into_owned();
    let hold = |number: u64| {
        let item = sample_auto_issue(&path, number, "Fix typo in tooltip");
        site.hub.seed_snapshot(&path, vec![item.clone()]);
        site.process_autopilot_events(
            &[sample_opened_event(&format!("ev-{number}"), &item)],
            std::slice::from_ref(&item),
        );
    };

    hold(41);

    let view = get_json(&site, "postil://localhost/api/autopilot");
    assert_eq!(view["pendingCount"], 1, "{view}");
    assert_eq!(view["entries"][0]["outcome"], "deferredDisk", "{view}");
    assert!(!built.exists(), "R1's build folder is freed");
    assert!(first.join("a.txt").is_file(), "R1's worktree stays");
    assert_eq!(thread(&site, "R1")["state"], "open");

    // Short whatever goes: the idle R1 is evicted, R2, with work not committed, kept whole.
    runner.set_test_disk(TestDisk {
        free_space: Some(Box::new(|| FLOOR - 1)),
        ..TestDisk::default()
    });
    hold(42);
    assert_eq!(
        get_json(&site, "postil://localhost/api/autopilot")["pendingCount"],
        2
    );
    assert!(!first.exists());
    assert_eq!(thread(&site, "R1")["state"], "evicted");
    assert_eq!(thread(&site, "R2")["state"], "open");
    assert_eq!(
        fs::read_to_string(second.join("mine.txt")).unwrap(),
        "mine\n"
    );
    assert!(second.join("target/debug/app").is_file());
}

/// A disk hold's cleanup takes no further step once Autopilot is paused or turned off while
/// it runs (issue #372): the idle thread it would free next keeps its build folder and its
/// worktree, and the other repositories are not asked.
#[test]
fn an_autopilot_disk_hold_s_cleanup_stops_when_autopilot_is_paused_or_turned_off() {
    use super::hub::{enable_autopilot, sample_auto_issue, sample_opened_event};
    use std::sync::atomic::{AtomicUsize, Ordering};

    for turned_off in [false, true] {
        let repo = TempRepo::new(if turned_off {
            "room-autopilot-off"
        } else {
            "room-autopilot-paused"
        });
        repo.write(".gitignore", "target/\n");
        repo.write("a.txt", "a\n");
        fs::create_dir_all(repo.root.join("target/debug")).unwrap();
        repo.write("target/debug/app", "built\n");
        let (site, nudges) = run_site(&repo, "writes");
        send_ended(&site, &nudges, "one", "R1");

        let first = worktree(&site, "R1");
        let built = first.join("target");
        assert!(built.is_dir());
        enable_autopilot(&site, &[]);

        let asked = Arc::new(AtomicBool::new(false));
        let asked_here = Arc::clone(&asked);
        site.runner().unwrap().set_space_reclaimer(Arc::new(
            move |_: &Path, _: &dyn Fn() -> bool| {
                asked_here.store(true, Ordering::SeqCst);
            },
        ));

        // Short of space whatever goes; the first measure is the hold's, and the cleanup's
        // first turns Autopilot off or pauses it, as the engineer would meanwhile.
        let autopilot = site.autopilot.clone();
        let settings_file = site.settings_file.clone().unwrap();
        let measured = AtomicUsize::new(0);
        site.runner().unwrap().set_test_disk(TestDisk {
            free_space: Some(Box::new(move || {
                if measured.fetch_add(1, Ordering::SeqCst) == 1 {
                    if turned_off {
                        let text = fs::read_to_string(&settings_file).unwrap();
                        let mut settings: serde_json::Value = serde_json::from_str(&text).unwrap();
                        settings["autopilot"]["enabled"] = serde_json::json!(false);
                        fs::write(&settings_file, settings.to_string()).unwrap();
                    } else {
                        autopilot.set_paused(true);
                    }
                }
                FLOOR - 1
            })),
            ..TestDisk::default()
        });

        let path = repo.root.to_string_lossy().into_owned();
        let item = sample_auto_issue(&path, 41, "Fix typo in tooltip");
        site.hub.seed_snapshot(&path, vec![item.clone()]);
        site.process_autopilot_events(
            &[sample_opened_event("ev-41", &item)],
            std::slice::from_ref(&item),
        );

        let view = get_json(&site, "postil://localhost/api/autopilot");
        assert_eq!(view["entries"][0]["outcome"], "deferredDisk", "{view}");
        assert!(
            built.join("debug/app").is_file(),
            "R1's build folder is kept"
        );
        assert_eq!(thread(&site, "R1")["state"], "open");
        assert!(
            !asked.load(Ordering::SeqCst),
            "no other repository is asked"
        );
        site.runner().unwrap().close();
    }
}

/// The cleanup of other repositories, asked for through the site, stops as its caller says
/// (issue #372): before an idle thread's build folder goes, between it and the worktree, or
/// not at all.
#[test]
fn a_cleanup_of_another_repository_stops_when_its_caller_says_so() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // What the caller is asked before: the other repositories, the first of them, R1's build
    // folder, its worktree.
    for (stops_at, built_left, state) in [
        (3, true, "open"),
        (4, false, "open"),
        (usize::MAX, false, "evicted"),
    ] {
        let other = TempRepo::new("room-stop-other");
        other.write(".gitignore", "target/\n");
        other.write("a.txt", "a\n");
        fs::create_dir_all(other.root.join("target/debug")).unwrap();
        other.write("target/debug/app", "built\n");
        let repo = TempRepo::new("room-stop");
        repo.write("a.txt", "a\n");
        repo.commit();

        let (site, nudges) = run_site(&other, "writes");
        let site = Arc::new(site);
        site.start_background_services();
        send_ended(&site, &nudges, "one", "R1");
        let idle = worktree(&site, "R1");
        assert!(idle.join("target/debug/app").is_file());

        let (status, body) = post(
            &site,
            "postil://localhost/api/open",
            &open_request(&repo.root),
        );
        assert_eq!(status, StatusCode::OK, "{body}");
        for root in [&repo.root, &other.root] {
            site.runner_for_repo(root).unwrap().set_test_disk(TestDisk {
                free_space: Some(Box::new(|| FLOOR - 1)),
                ..TestDisk::default()
            });
        }

        let asked = AtomicUsize::new(0);
        site.runner()
            .unwrap()
            .make_room_on_disk(&|| asked.fetch_add(1, Ordering::SeqCst) + 1 >= stops_at);

        assert_eq!(
            idle.join("target/debug/app").is_file(),
            built_left,
            "stopped at {stops_at}"
        );
        assert_eq!(idle.is_dir(), state == "open", "stopped at {stops_at}");

        let (status, body) = post(
            &site,
            "postil://localhost/api/open",
            &open_request(&other.root),
        );
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(thread(&site, "R1")["state"], state, "stopped at {stops_at}");
        site.shutdown();
    }
}

/// A project opened before the background services start, as the one Postil opens at its start
/// is, asks the other repositories for room too.
#[test]
fn the_project_open_at_the_start_frees_the_other_repositories_worktrees() {
    let other = TempRepo::new("room-start-other");
    other.write("a.txt", "a\n");
    let repo = TempRepo::new("room-start");
    repo.write("a.txt", "a\n");
    repo.commit();

    let (site, nudges) = run_site(&other, "writes");
    send_ended(&site, &nudges, "one", "R1");
    let idle = worktree(&site, "R1");
    let (status, body) = post(
        &site,
        "postil://localhost/api/open",
        &open_request(&repo.root),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    for root in [&repo.root, &other.root] {
        site.runner_for_repo(root).unwrap().set_test_disk(TestDisk {
            free_space: Some(Box::new(|| FLOOR - 1)),
            ..TestDisk::default()
        });
    }

    let site = Arc::new(site);
    site.start_background_services();
    assert!(idle.is_dir());
    site.runner().unwrap().make_room_on_disk(&|| false);
    assert!(
        !idle.exists(),
        "the other repository's idle thread is freed"
    );
    site.shutdown();
}
