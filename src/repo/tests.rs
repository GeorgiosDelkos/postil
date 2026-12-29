use std::process::Command;

use super::*;
use crate::testing::TempDir;

/// Initializes a temporary git repository with a local author identity so `commit_all` does not
/// depend on the host user's global `~/.gitconfig`.
fn init_repo(root: &Path) {
    git(root, &["init", "--quiet"]).unwrap();
    git(root, &["config", "user.name", "Postil Test"]).unwrap();
    git(root, &["config", "user.email", "test@example.invalid"]).unwrap();
}

/// Runs `list` as a [`Shared`] listing's run on a thread of its own, held until a second
/// caller waits for it, and returns what the two callers got, the one that ran it first.
fn shared_by_two(
    shared: &Shared<Vec<String>>,
    list: impl FnOnce() -> Result<Vec<String>> + Send,
) -> (Option<Result<Vec<String>>>, Result<Vec<String>>) {
    let (started, is_started) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    std::thread::scope(|scope| {
        let leader = scope.spawn(move || {
            shared.get(|| {
                started.send(()).unwrap();
                released.recv().unwrap();
                list()
            })
        });

        is_started.recv().unwrap();
        let waiter = scope.spawn(|| shared.get(|| Ok(vec!["a run of its own".to_owned()])));

        // The slot, the leader and the waiter each hold the run.
        while shared
            .0
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|flight| Arc::strong_count(flight) < 3)
        {
            std::thread::yield_now();
        }
        release.send(()).unwrap();

        (leader.join().ok(), waiter.join().unwrap())
    })
}

#[test]
fn callers_at_once_share_one_run_of_a_listing_and_the_next_caller_starts_another() {
    let shared = Shared::new();
    let listed = || Ok(vec!["a.rs".to_owned()]);
    let (led, waited) = shared_by_two(&shared, listed);
    assert_eq!(led.unwrap().unwrap(), ["a.rs"]);
    assert_eq!(waited.unwrap(), ["a.rs"]);

    // The run ended: nothing of it is kept for the next caller.
    assert!(shared.0.lock().unwrap().is_none());
    assert_eq!(
        shared.get(|| Ok(vec!["b.rs".to_owned()])).unwrap(),
        ["b.rs"]
    );

    // A failed run fails its waiter with the same words.
    let failed = || Err(Error::BadRequest("no listing".to_owned()));
    let (led, waited) = shared_by_two(&shared, failed);
    assert!(matches!(led, Some(Err(Error::BadRequest(_)))));
    assert!(matches!(waited, Err(Error::Git { stderr, .. }) if stderr.contains("no listing")));
}

#[test]
fn a_listing_whose_run_panics_fails_its_waiter_and_frees_the_next_caller() {
    let shared = Shared::new();
    let (led, waited) = shared_by_two(&shared, || panic!("the listing panics"));
    assert!(led.is_none());
    assert!(matches!(waited, Err(Error::Git { stderr, .. }) if stderr.contains("cut short")));
    assert_eq!(
        shared.get(|| Ok(vec!["b.rs".to_owned()])).unwrap(),
        ["b.rs"]
    );
}

#[test]
fn a_folder_named_like_an_option_is_still_asked_about_as_a_path() {
    let dir = TempDir::new("repo-ignored-dash");
    let repo = Repo::init(dir.path()).unwrap();
    fs::write(dir.path().join(".gitignore"), "-build/\ntarget/\n").unwrap();

    let asked = ["-build/", "target/", "src/"].map(str::to_owned);
    let ignored = repo.ignored_among(&asked);
    assert!(ignored.contains("-build/"), "not read as an option");
    assert!(ignored.contains("target/"));
    assert!(!ignored.contains("src/"));
    assert!(repo.ignored_among(&asked[2..]).is_empty(), "none ignored");
}

/// git lists `logs/` and `web/` too, as folders with nothing but ignored files in them;
/// no rule ignores either, and a thread's cleanup moves every folder listed to the trash.
#[test]
fn a_folder_that_only_holds_ignored_files_is_not_an_ignored_folder() {
    let dir = TempDir::new("repo-ignored-folders");
    let repo = Repo::init(dir.path()).unwrap();
    let rules = "*.log\ntarget/\nnode_modules/\n";
    fs::write(dir.path().join(".gitignore"), rules).unwrap();
    for (folder, file) in [
        ("logs", "a.log"),
        ("target", "built"),
        ("web/node_modules", "module"),
        ("src", "b.log"),
    ] {
        fs::create_dir_all(dir.path().join(folder)).unwrap();
        fs::write(dir.path().join(folder).join(file), "x").unwrap();
    }
    fs::write(dir.path().join("src/a.rs"), "x").unwrap();

    assert_eq!(
        repo.ignored_folders().unwrap(),
        ["target", "web/node_modules"]
    );
}

/// Each ignored path is named by what a rule ignores, never by a folder that only holds it.
#[test]
fn an_ignored_file_is_listed_by_its_own_path_in_a_folder_that_holds_nothing_else() {
    let dir = TempDir::new("repo-ignored-entries");
    let repo = Repo::init(dir.path()).unwrap();
    fs::write(dir.path().join(".gitignore"), ".env\ntarget/\n").unwrap();
    fs::create_dir_all(dir.path().join("sub/deep/target/debug")).unwrap();
    for file in ["sub/deep/.env", "sub/deep/target/debug/app", ".env"] {
        fs::write(dir.path().join(file), "x").unwrap();
    }

    assert_eq!(
        repo.ignored_entries().unwrap(),
        [".env", "sub/deep/.env", "sub/deep/target/"]
    );
}

/// The submodules of a commit are read from its tree, each with the commit it names, and
/// whether the engineer's copy has that commit is asked of a copy that is there alone.
#[test]
fn a_submodule_is_told_with_its_commit_and_whether_the_copy_here_has_it() {
    let dir = TempDir::new("repo-submodule-moved");
    init_repo(dir.path());
    let repo = Repo::open(dir.path()).unwrap();
    let commit = |sub: &str, of: &str| {
        let gitlink = format!("160000,{of},{sub}");
        git(
            dir.path(),
            &["update-index", "--add", "--cacheinfo", &gitlink],
        )
        .unwrap();
        git(dir.path(), &["commit", "--quiet", "-m", "move"]).unwrap();

        repo.head().unwrap().unwrap()
    };
    let (one, two) = ("1".repeat(40), "2".repeat(40));
    let fork = commit("still", &one);
    commit("sub", &one);
    let tip = commit("sub", &two);
    let (still, sub) = ("still".to_owned(), "sub".to_owned());
    let at_fork = [(still.clone(), one.clone())];
    assert_eq!(repo.submodules_at(&fork).unwrap(), at_fork);
    assert_eq!(
        repo.submodules_at(&tip).unwrap(),
        [(still, one), (sub, two.clone())]
    );

    // Not checked out here, the folder is this repository's own: its commits are not the copy's.
    let copy = dir.path().join("sub");
    fs::create_dir(&copy).unwrap();
    assert!(!repo.submodule_has("sub", &tip));

    init_repo(&copy);
    git(&copy, &["commit", "--quiet", "--allow-empty", "-m", "one"]).unwrap();
    let theirs = Repo::open(&copy).unwrap().head().unwrap().unwrap();
    assert!(repo.submodule_has("sub", &theirs));
    assert!(!repo.submodule_has("sub", &two));
}

#[test]
fn a_path_git_cannot_judge_loses_only_itself_not_the_folders_after_it() {
    let dir = TempDir::new("repo-ignored-beyond-link");
    let repo = Repo::init(dir.path()).unwrap();
    fs::write(dir.path().join(".gitignore"), "target/\nnode_modules/\n").unwrap();
    fs::create_dir(dir.path().join("real")).unwrap();
    std::os::unix::fs::symlink("real", dir.path().join("link")).unwrap();

    // git stops the whole batch at a path beyond a symbolic link (exit 128).
    let asked = ["target/", "link/x/", "node_modules/"].map(str::to_owned);
    let ignored = repo.ignored_among(&asked);
    assert!(ignored.contains("target/"), "{ignored:?}");
    assert!(
        ignored.contains("node_modules/"),
        "asked after the failure: {ignored:?}"
    );
    assert!(!ignored.contains("link/x/"));
}

#[test]
fn the_memory_name_is_the_remote_s_last_segment_as_hippius_mem_reads_it() {
    for (url, name) in [
        (
            "https://github.com/GeorgiosDelkos/postil.git",
            Some("postil"),
        ),
        ("https://github.com/GeorgiosDelkos/postil", Some("postil")),
        ("git@github.com:GeorgiosDelkos/postil.git\n", Some("postil")),
        ("ssh://git@host.example:22/team/postil", Some("postil")),
        ("https://github.com/team/postil.git/", Some("postil")),
        // A nested group: the last segment, and one `.git` only.
        (
            "https://gitlab.com/group/sub/tool.git.git",
            Some("tool.git"),
        ),
        // An org alone, a local path and a drive letter name no repository.
        ("https://github.com/team", None),
        ("/srv/git/postil.git", None),
        ("C:/work/postil", None),
        // A two-character host is a host.
        ("git@gh:team/postil", Some("postil")),
        ("", None),
    ] {
        assert_eq!(memory_repo_name(url), name, "{url:?}");
    }
}

#[test]
fn the_memory_name_comes_from_origin_and_not_from_the_folder() {
    let dir = TempDir::new("repo-memory-name");
    let root = dir.path().join("agent-worktree");
    fs::create_dir(&root).unwrap();
    git(&root, &["init", "--quiet"]).unwrap();

    let repo = Repo::open(&root).unwrap();
    assert_eq!(repo.memory_name(), None, "no origin: no name");

    git(
        &root,
        &["remote", "add", "origin", "git@github.com:Owner/postil.git"],
    )
    .unwrap();
    assert_eq!(repo.memory_name().as_deref(), Some("postil"));
}

#[test]
fn a_working_tree_whose_git_folder_is_gone_fails_instead_of_reaching_the_one_above() {
    let dir = TempDir::new("repo-no-search-up");
    git(dir.path(), &["init", "--quiet"]).unwrap();
    let inner = dir.path().join("inner");
    fs::create_dir(&inner).unwrap();
    git(&inner, &["init", "--quiet"]).unwrap();
    fs::write(inner.join("a.txt"), "a\n").unwrap();

    let repo = Repo::open(&inner).unwrap();
    assert_eq!(repo.changed().unwrap(), ["a.txt"]);

    fs::remove_dir_all(inner.join(".git")).unwrap();

    // The outer repository would list `inner/a.txt` as untracked.
    let error = repo.changed().unwrap_err();
    assert!(
        matches!(&error, Error::Git { stderr, .. } if stderr.contains("not a git repository")),
        "{error:?}"
    );
}

/// Each `git worktree add` reads every other worktree's record, which one being added
/// beside it holds half written for a moment: started together, every add still succeeds.
#[test]
fn worktrees_added_at_once_are_all_made() {
    let dir = TempDir::new("repo-worktrees-at-once");
    let root = dir.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    init_repo(&root);
    fs::write(root.join("a.txt"), "one\n").unwrap();
    let repo = Repo::open(&root).unwrap();
    let fork = repo.commit_all("first").unwrap();
    let fork = fork.as_str();

    for round in 0..8 {
        std::thread::scope(|scope| {
            let adds: Vec<_> = (0..16)
                .map(|n| {
                    let (repo, dir) = (&repo, &dir);
                    scope.spawn(move || {
                        let branch = format!("w{round}-{n}");
                        let path = dir.path().join(&branch);
                        repo.add_worktree(
                            &path,
                            Checkout::New {
                                branch: &branch,
                                fork,
                            },
                        )
                    })
                })
                .collect();
            for add in adds {
                add.join().unwrap().unwrap();
            }
        });
    }
}

/// A linked worktree's branch is in the common git dir: its `HEAD` is read from there,
/// without asking git, and follows a commit made in the worktree.
#[test]
fn a_linked_worktree_s_head_is_read_from_the_common_git_dir() {
    let dir = TempDir::new("repo-worktree-head");
    let root = dir.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    init_repo(&root);
    fs::write(root.join("a.txt"), "one\n").unwrap();
    let repo = Repo::open(&root).unwrap();
    let fork = repo.commit_all("first").unwrap();

    let path = dir.path().join("linked");
    let checkout = Checkout::New {
        branch: "postil/r1",
        fork: &fork,
    };
    repo.add_worktree(&path, checkout).unwrap();
    let tree = Repo::open(&path).unwrap();
    assert_eq!(tree.head_from_files().as_deref(), Some(fork.as_str()));

    fs::write(path.join("a.txt"), "two\n").unwrap();
    let tip = tree.commit_all("second").unwrap();
    assert_ne!(tip, fork);
    assert_eq!(tree.head_from_files().as_deref(), Some(tip.as_str()));
    assert_eq!(repo.branch_commit("postil/r1").unwrap(), Some(tip));
}

#[test]
fn working_diff_is_against_head_or_nothing_and_shows_new_files() {
    let dir = TempDir::new("repo-working-diff");
    init_repo(dir.path());
    let repo = Repo::open(dir.path()).unwrap();
    let working_diff = || {
        let diff = repo.working_diff(None).unwrap();
        assert_eq!(diff.too_large, []);
        diff.patch
    };

    fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    git(dir.path(), &["add", "a.txt"]).unwrap();
    // No commit yet: all of it is new, staged or not.
    let unborn = working_diff();
    assert!(unborn.contains("--- /dev/null\n+++ b/a.txt\n"), "{unborn}");
    assert!(unborn.contains("+one\n"), "{unborn}");
    fs::write(dir.path().join("a.txt"), "two\n").unwrap();

    repo.commit_all("first").unwrap();
    assert_eq!(working_diff(), "");

    // Staged and unstaged changes alike are against HEAD.
    fs::write(dir.path().join("a.txt"), "three\n").unwrap();
    git(dir.path(), &["add", "a.txt"]).unwrap();
    let staged = working_diff();
    assert!(staged.contains("-two\n+three\n"), "{staged}");

    // The format is the page's whatever the config: a rename is a removal and an addition,
    // under `a/` and `b/`.
    repo.commit_all("second").unwrap();
    git(dir.path(), &["config", "diff.mnemonicPrefix", "true"]).unwrap();
    git(dir.path(), &["config", "diff.renames", "true"]).unwrap();
    git(dir.path(), &["mv", "a.txt", "b.txt"]).unwrap();
    let moved = working_diff();
    assert!(!moved.contains("rename from"), "{moved}");

    // An untracked file is new, also one named like the revision; an ignored one is not shown.
    fs::write(dir.path().join("head"), "a file\n").unwrap();
    fs::write(dir.path().join(".git/info/exclude"), "secret\n").unwrap();
    fs::write(dir.path().join("secret"), "no\n").unwrap();
    let new = working_diff();
    assert!(new.contains("--- /dev/null\n+++ b/head\n"), "{new}");
    assert!(!new.contains("secret"), "{new}");

    let alone = repo.working_diff(Some("head")).unwrap();
    assert!(alone.patch.contains("+a file\n"), "{alone:?}");
    assert!(!alone.patch.contains("b.txt"), "{alone:?}");

    fs::remove_file(dir.path().join("head")).unwrap();
    assert!(moved.contains("--- a/a.txt\n+++ /dev/null\n"), "{moved}");
    assert!(moved.contains("--- /dev/null\n+++ b/b.txt\n"), "{moved}");
}

#[test]
fn a_file_s_commits_are_its_own_and_each_shows_what_it_changed() {
    let dir = TempDir::new("repo-file-commits");
    init_repo(dir.path());
    let repo = Repo::open(dir.path()).unwrap();
    let write = |file: &str, text: &str| fs::write(dir.path().join(file), text).unwrap();
    write("a[1].txt", "one\n");
    assert_eq!(repo.file_commits("a[1].txt").unwrap(), []);
    repo.commit_all("first").unwrap();

    // `a[1].txt` as a pattern names this file.
    write("a1.txt", "other\n");
    repo.commit_all("another file").unwrap();
    write("a[1].txt", "two\n");
    write("a1.txt", "more\n");
    repo.commit_all("second").unwrap();

    let commits = repo.file_commits("a[1].txt").unwrap();
    let subjects: Vec<&str> = commits.iter().map(|commit| &*commit.subject).collect();
    assert_eq!(subjects, ["second", "first"]);
    assert_eq!(commits[0].id.len(), 40);
    assert!(commits[0].at.contains('T'), "{}", commits[0].at);

    let second = repo.file_commit_diff("a[1].txt", &commits[0].id).unwrap();
    assert!(second.patch.contains("-one\n+two\n"), "{}", second.patch);
    assert!(!second.patch.contains("a1.txt"), "{}", second.patch);

    write("a[1].txt", "three\n");
    write("a1.txt", "most\n");
    let uncommitted = repo.working_diff(Some("a[1].txt")).unwrap();
    assert!(
        uncommitted.patch.contains("-two\n+three\n"),
        "{uncommitted:?}"
    );
    assert!(!uncommitted.patch.contains("a1.txt"), "{uncommitted:?}");

    // The first commit has no parent: the file is new in it.
    let first = repo.file_commit_diff("a[1].txt", &commits[1].id).unwrap();
    assert!(
        first.patch.contains("--- /dev/null\n+++ b/a[1].txt\n"),
        "{}",
        first.patch
    );
    assert!(matches!(
        repo.file_commit_diff("a[1].txt", "--output=x"),
        Err(Error::BadRequest(_))
    ));
    assert!(matches!(
        repo.file_commits("../a.txt"),
        Err(Error::OutsideRepository { .. })
    ));
}

/// A tracked file saved again with the same text has new stat data and no change. `git
/// diff` would by default write the stat data to the index, under the index's lock, which
/// the engineer's or an agent's own `git add` at that moment then fails on.
#[test]
fn working_diff_leaves_the_index_alone_when_only_a_file_s_time_changed() {
    let dir = TempDir::new("repo-working-diff-index");
    init_repo(dir.path());
    let repo = Repo::open(dir.path()).unwrap();
    let file = dir.path().join("a.txt");
    fs::write(&file, "one\n").unwrap();
    repo.commit_all("first").unwrap();

    let index = dir.path().join(".git/index");
    for against_head in [true, false] {
        if !against_head {
            fs::remove_dir_all(dir.path().join(".git/refs/heads")).unwrap();
            assert_eq!(repo.head().unwrap(), None);
        }

        let touched = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let opened = File::options().write(true).open(&file).unwrap();
        opened.set_modified(touched).unwrap();
        drop(opened);

        let before = fs::read(&index).unwrap();
        let diff = repo.working_diff(None).unwrap();
        assert_eq!(diff.patch.is_empty(), against_head, "{diff:?}");
        assert!(fs::read(&index).unwrap() == before, "the index was written");
    }
}

/// Git refuses to add a nested repository with no commit, and so to snapshot the working tree.
#[test]
fn working_diff_shows_the_tracked_changes_beside_what_git_cannot_add() {
    let dir = TempDir::new("repo-working-diff-unaddable");
    init_repo(dir.path());
    let repo = Repo::open(dir.path()).unwrap();
    fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    repo.commit_all("first").unwrap();
    fs::write(dir.path().join("a.txt"), "two\n").unwrap();

    let nested = dir.path().join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "--quiet"]).unwrap();
    fs::write(nested.join("b.txt"), "b\n").unwrap();
    assert!(matches!(repo.snapshot(), Err(Error::Git { .. })));

    for file in [None, Some("a.txt")] {
        let diff = repo.working_diff(file).unwrap();
        assert!(diff.patch.contains("-one\n+two\n"), "{diff:?}");
        assert_eq!(diff.new_files_left_out, file.is_none());
    }

    // A new file asked for by name is not said to be committed.
    fs::write(dir.path().join("new.txt"), "new\n").unwrap();
    let diff = repo.working_diff(Some("new.txt")).unwrap();
    assert_eq!(diff.patch, "");
    assert!(diff.new_files_left_out);

    // Once git can read it all again, so are the new files.
    fs::remove_dir_all(nested.join(".git")).unwrap();
    let diff = repo.working_diff(None).unwrap();
    assert!(diff.patch.contains("+++ b/nested/b.txt\n"), "{diff:?}");
    assert!(!diff.new_files_left_out);
}

/// A repository whose working tree changes `small.txt` (one line), `large.txt` (400
/// lines of 100 bytes added, 2 removed), `tiny.txt` (one line), a binary file, and renames
/// `old.txt` to `new.txt`: the diffs the bounded reader's tests read.
fn repo_with_a_large_change(name: &str) -> (TempDir, Repo) {
    let dir = TempDir::new(name);
    init_repo(dir.path());
    let repo = Repo::open(dir.path()).unwrap();
    let write = |file: &str, text: &[u8]| fs::write(dir.path().join(file), text).unwrap();
    write("large.txt", b"first\nsecond\n");
    write("small.txt", b"one\n");
    write("tiny.txt", b"one\n");
    write("old.txt", b"moved\n");
    write("image.bin", b"\0\x01\x02");
    repo.commit_all("first").unwrap();

    write(
        "large.txt",
        format!("{}\n", "x".repeat(99)).repeat(400).as_bytes(),
    );
    write("small.txt", b"two\n");
    write("tiny.txt", b"two\n");
    write("image.bin", b"\0\x03\x04");
    git(dir.path(), &["mv", "old.txt", "new.txt"]).unwrap();

    (dir, repo)
}

/// The paths of `patch`'s `diff --git` headers that have at least one hunk after them.
fn files_with_hunks(patch: &str) -> Vec<&str> {
    patch
        .split("diff --git a/")
        .skip(1)
        .filter(|file| file.contains("\n@@ "))
        .filter_map(|file| file.split(' ').next())
        .collect()
}

#[test]
fn a_diff_within_the_total_is_whole_whatever_one_file_takes() {
    let (_dir, repo) = repo_with_a_large_change("repo-diff-fits");

    // The large file's diff is some 40 kB: over the bound of one file, within the total.
    let limits = DiffLimits {
        total: 1_000_000,
        file: 1_000,
        read: u64::MAX,
    };
    let diff = repo.working_diff_within(None, limits).unwrap();
    assert_eq!(diff.too_large, []);
    assert_eq!(diff.patch.matches("\n+xxx").count(), 400);
    assert_eq!(
        files_with_hunks(&diff.patch),
        ["large.txt", "new.txt", "old.txt", "small.txt", "tiny.txt"]
    );

    // A binary file has its header and no hunk, and a rename is a removal and an addition.
    assert!(
        diff.patch
            .contains("Binary files a/image.bin and b/image.bin differ\n"),
        "{}",
        diff.patch
    );
    assert!(diff.patch.contains("--- a/old.txt\n+++ /dev/null\n"));
    assert!(diff.patch.contains("--- /dev/null\n+++ b/new.txt\n"));

    // The run's diff is read the same way.
    let before = repo.head().unwrap().unwrap();
    let after = repo.snapshot().unwrap();
    assert_eq!(repo.diff(&before, &after).unwrap(), diff);
}

#[test]
fn a_diff_over_the_total_drops_the_hunks_of_the_file_over_its_bound() {
    let (_dir, repo) = repo_with_a_large_change("repo-diff-one-large");

    // The total is passed in the large file, the second of the six; the others fit.
    let limits = DiffLimits {
        total: 20_000,
        file: 5_000,
        read: u64::MAX,
    };
    let diff = repo.working_diff_within(None, limits).unwrap();
    assert_eq!(
        diff.too_large,
        [TooLarge {
            file: 1,
            added: 400,
            removed: 2
        }]
    );
    assert!(diff.patch.len() < 5_000, "{}", diff.patch.len());

    // Every file is still listed, the large one with its header lines alone.
    assert_eq!(diff.patch.matches("diff --git ").count(), 6);
    assert!(
        diff.patch
            .contains("--- a/large.txt\n+++ b/large.txt\ndiff --git a/new.txt b/new.txt\n"),
        "{}",
        diff.patch
    );
    assert_eq!(
        files_with_hunks(&diff.patch),
        ["new.txt", "old.txt", "small.txt", "tiny.txt"]
    );
    assert!(
        diff.patch
            .contains("Binary files a/image.bin and b/image.bin differ\n")
    );
    assert!(diff.patch.contains("-one\n+two\n"), "{}", diff.patch);

    // As the page reads it (`ui/patch.js`, `parsePatch`).
    assert_eq!(
        serde_json::to_value(&diff).unwrap()["tooLarge"],
        serde_json::json!([{ "file": 1, "added": 400, "removed": 2 }])
    );
}

/// The total is passed after the large file was read whole: its hunks are dropped then,
/// and the files after it are placed right in the patch closed up over them.
#[test]
fn a_file_read_before_the_total_was_passed_is_held_to_its_bound_too() {
    let (dir, repo) = repo_with_a_large_change("repo-diff-large-first");
    let line = format!("{}\n", "y".repeat(99));
    fs::write(dir.path().join("small.txt"), line.repeat(30)).unwrap();
    fs::write(dir.path().join("tiny.txt"), line.repeat(30)).unwrap();

    // The large file (some 40 kB) fits the total alone, not with the two after it
    // (some 3 kB each), which fit once it is dropped.
    let limits = DiffLimits {
        total: 43_000,
        file: 5_000,
        read: u64::MAX,
    };
    let diff = repo.working_diff_within(None, limits).unwrap();
    assert_eq!(
        diff.too_large,
        [TooLarge {
            file: 1,
            added: 400,
            removed: 2
        }]
    );
    assert_eq!(
        files_with_hunks(&diff.patch),
        ["new.txt", "old.txt", "small.txt", "tiny.txt"]
    );
    assert_eq!(diff.patch.matches("\n+yyy").count(), 60);
    assert!(!diff.patch.contains("xxx"), "{}", diff.patch);
}

#[test]
fn a_diff_over_the_total_in_small_files_keeps_those_that_fit_and_lists_the_rest() {
    let (dir, repo) = repo_with_a_large_change("repo-diff-total");
    fs::write(dir.path().join("large.txt"), "third\n").unwrap();

    // No file is over its bound, and the total is passed at the end of `old.txt`: the
    // files before it keep their hunks, and it and those after it their counts alone.
    let whole = repo.working_diff(None).unwrap().patch;
    let limits = DiffLimits {
        total: whole.find("diff --git a/small.txt").unwrap() as u64 - 1,
        file: 5_000,
        read: u64::MAX,
    };
    let diff = repo.working_diff_within(None, limits).unwrap();
    assert_eq!(files_with_hunks(&diff.patch), ["large.txt", "new.txt"]);

    let counts = |file, added, removed| TooLarge {
        file,
        added,
        removed,
    };
    assert_eq!(
        diff.too_large,
        [counts(3, 0, 1), counts(4, 1, 1), counts(5, 1, 1)]
    );
    assert_eq!(diff.patch.matches("diff --git ").count(), 6);
    assert!(diff.patch.contains("deleted file mode"), "{}", diff.patch);
}

/// A line longer than the reader's piece passes in pieces: its start alone is looked at,
/// so text that reads like a header inside it is no header, and it counts once.
#[test]
fn a_line_longer_than_a_piece_is_one_line() {
    let long = format!("{}diff --git a/x b/x\n", "z".repeat(DIFF_CHUNK - "+".len()));
    let output =
        format!("diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+{long}");

    let read = |limits| {
        let mut filter = DiffFilter::new(limits);
        filter.read(output.as_bytes()).unwrap();
        filter.finish()
    };

    let whole = read(DiffLimits::PAGE);
    assert_eq!(whole.patch, output);
    assert_eq!(whole.too_large, []);

    let cut = read(DiffLimits {
        total: 100,
        file: 100,
        read: u64::MAX,
    });
    assert_eq!(
        cut.patch,
        "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n"
    );
    assert_eq!(
        cut.too_large,
        [TooLarge {
            file: 0,
            added: 1,
            removed: 1
        }]
    );
}

/// Past the most that is read of a diff, git is stopped and the reply says it was cut
/// short: the files read whole are in it, the one being read is listed without its
/// hunks, and the rest are not there. That is no error, though git ended at a closed pipe.
#[test]
fn a_diff_past_what_is_read_is_cut_short_and_says_so() {
    let dir = TempDir::new("repo-working-diff-cut-short");
    init_repo(dir.path());
    let repo = Repo::open(dir.path()).unwrap();

    // Three files that each grow by 2 MiB, more than a pipe holds, so git is still
    // writing when the reading stops in the second.
    let names = ["a.txt", "b.txt", "c.txt"];
    for name in names {
        fs::write(dir.path().join(name), "one\n").unwrap();
    }
    repo.commit_all("first").unwrap();

    let text = "a line of the file\n".repeat(2 * 1024 * 1024 / 19);
    for name in names {
        fs::write(dir.path().join(name), &text).unwrap();
    }

    let limits = DiffLimits {
        total: u64::MAX,
        file: u64::MAX,
        read: 3 * 1024 * 1024,
    };
    let diff = repo.working_diff_within(None, limits).unwrap();
    assert!(diff.cut_short);
    assert!(diff.patch.contains("+++ b/a.txt\n@@"), "a.txt is whole");
    assert!(
        diff.patch.ends_with("+++ b/b.txt\n"),
        "b.txt lost its hunks"
    );
    assert!(!diff.patch.contains("c.txt"), "c.txt was not reached");
    assert_eq!(diff.too_large.len(), 1);
    assert_eq!(diff.too_large[0].file, 1);

    let whole = repo.working_diff_within(None, DiffLimits::PAGE).unwrap();
    assert!(!whole.cut_short);
    assert!(whole.patch.contains("c.txt"));
}

/// A diff with a change to a file not in UTF-8 is shown, with a replacement character;
/// and git's warnings, one a file, are read beside the diff, so a flood of them (more than
/// a pipe holds) does not leave git and Postil each waiting on the other.
#[test]
fn working_diff_shows_a_latin_1_change_and_outlasts_a_warning_for_every_file() {
    let dir = TempDir::new("repo-working-diff-stderr");
    init_repo(dir.path());
    let repo = Repo::open(dir.path()).unwrap();
    fs::write(dir.path().join("latin.txt"), b"caf\xe9\n").unwrap();
    let files = 1500;
    for file in 0..files {
        fs::write(dir.path().join(format!("f{file}.txt")), "one\n").unwrap();
    }
    repo.commit_all("first").unwrap();

    fs::write(dir.path().join("latin.txt"), b"th\xe9\n").unwrap();
    let diff = repo.working_diff(None).unwrap().patch;
    assert!(diff.contains("+th\u{fffd}\n"), "{diff}");

    // Each changed file has git warn that its line endings will change.
    git(dir.path(), &["config", "core.autocrlf", "true"]).unwrap();
    for file in 0..files {
        fs::write(dir.path().join(format!("f{file}.txt")), "two\n").unwrap();
    }

    let (done, finished) = std::sync::mpsc::channel();
    let root = dir.path().to_owned();
    std::thread::spawn(move || {
        let repo = Repo::open(&root).unwrap();
        drop(
            done.send(
                repo.working_diff(None)
                    .map(|diff| diff.patch.matches("+two").count()),
            ),
        );
    });
    let counted = finished
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("the diff ended");
    assert_eq!(counted.unwrap(), files);
}

/// A file written outside a sparse checkout's patterns is in the snapshot, which git's
/// `add --all` refuses without `--sparse`.
#[test]
fn a_snapshot_in_a_sparse_checkout_holds_a_file_outside_its_patterns() {
    let dir = TempDir::new("repo-snapshot-sparse");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();
    git(root, &["config", "user.name", "Postil Test"]).unwrap();
    git(root, &["config", "user.email", "test@example.invalid"]).unwrap();

    fs::create_dir_all(root.join("a")).unwrap();
    fs::create_dir_all(root.join("b")).unwrap();
    fs::write(root.join("a/x"), "x\n").unwrap();
    fs::write(root.join("b/y"), "y\n").unwrap();
    git(root, &["add", "--all"]).unwrap();
    git(root, &["commit", "--quiet", "-m", "first"]).unwrap();
    git(root, &["sparse-checkout", "set", "a"]).unwrap();

    let repo = Repo::open(root).unwrap();
    fs::create_dir_all(root.join("b")).unwrap();
    fs::write(root.join("b/z"), "z\n").unwrap();

    let tree = repo.snapshot().unwrap();
    let listed = git(root, &["ls-tree", "-r", "--name-only", &tree]).unwrap();
    assert!(listed.lines().any(|path| path == "b/z"), "{listed}");
}

/// A submodule moved by a commit is in the commit's patch as git apply reads it, whatever
/// the engineer's `diff.submodule`.
#[test]
fn a_patch_holds_a_submodule_s_move_whatever_the_config() {
    let dir = TempDir::new("repo-patch-submodule");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();
    git(root, &["config", "user.name", "Postil Test"]).unwrap();
    git(root, &["config", "user.email", "test@example.invalid"]).unwrap();
    fs::write(root.join("a.txt"), "a\n").unwrap();
    git(root, &["add", "--all"]).unwrap();
    git(root, &["commit", "--quiet", "-m", "first"]).unwrap();
    let first = git(root, &["rev-parse", "HEAD"]).unwrap().trim().to_owned();

    let second = "1111111111111111111111111111111111111111";
    let gitlink = format!("160000,{second},sub");
    git(root, &["update-index", "--add", "--cacheinfo", &gitlink]).unwrap();
    git(root, &["commit", "--quiet", "-m", "sub"]).unwrap();
    let moved = git(root, &["rev-parse", "HEAD"]).unwrap().trim().to_owned();

    git(root, &["config", "diff.submodule", "log"]).unwrap();
    git(root, &["config", "diff.ignoreSubmodules", "all"]).unwrap();
    let repo = Repo::open(root).unwrap();
    let patch = String::from_utf8(repo.patch(&first, &moved).unwrap()).unwrap();
    assert!(
        patch.contains(&format!("+Subproject commit {second}")),
        "{patch}"
    );

    // Its folder, with its files, is no file's place taken.
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/in.txt"), "in\n").unwrap();
    let changes = repo.file_changes(&first, &moved).unwrap();
    repo.check_room(&changes).unwrap();
}

/// With `diff.context` set to 0 a patch's hunks have no line around them, and `git apply`
/// refuses one that removes a line, even on the very files the patch was made from.
#[test]
fn a_patch_applies_whatever_context_the_config_asks_for() {
    let dir = TempDir::new("repo-patch-context");
    let root = dir.path();
    init_repo(root);
    let repo = Repo::open(root).unwrap();
    fs::write(root.join("a.txt"), "1\n2\n3\n4\n5\n6\n7\n8\n").unwrap();
    let fork = repo.commit_all("first").unwrap();

    let changed = "1\n2\nnew\n3\n4\n5\n7\n8\n";
    fs::write(root.join("a.txt"), changed).unwrap();
    let tip = repo.commit_all("second").unwrap();

    git(root, &["config", "diff.context", "0"]).unwrap();
    git(root, &["checkout", "--quiet", &fork, "--", "a.txt"]).unwrap();
    repo.apply(&fork, &tip).unwrap();
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), changed);
}

#[test]
fn a_snapshot_another_holds_the_lock_on_keeps_its_index() {
    let dir = TempDir::new("repo-snapshot-locked");
    git(dir.path(), &["init", "--quiet"]).unwrap();
    let repo = Repo::open(dir.path()).unwrap();
    fs::write(dir.path().join("a.txt"), "a\n").unwrap();
    repo.snapshot().unwrap();

    let copies = repo.index_copies();
    let index = repo.snapshot_dir().join("index");
    let lock = repo.snapshot_dir().join("index.lock");

    fs::write(dir.path().join("a.txt"), "b\n").unwrap();
    fs::write(&lock, "").unwrap();

    let error = repo.snapshot().unwrap_err();
    assert!(matches!(&error, Error::Git { stderr, .. } if stderr.contains("index.lock")));
    assert!(index.exists(), "kept for the next snapshot");

    fs::remove_file(&lock).unwrap();
    repo.snapshot().unwrap();
    assert_eq!(repo.index_copies(), copies, "not copied again");
}

#[test]
fn changed_paths_lists_added_deleted_modified_and_type_changed_files() {
    let dir = TempDir::new("repo-changed-paths");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();
    git(root, &["config", "user.name", "Postil Test"]).unwrap();
    git(
        root,
        &["config", "user.email", "postil-test@example.invalid"],
    )
    .unwrap();

    let commit = || {
        git(root, &["add", "--all"]).unwrap();
        git(root, &["commit", "--quiet", "--message", "c"]).unwrap();
        Repo::open(root).unwrap().head().unwrap().unwrap()
    };

    fs::write(root.join("old.txt"), "the same text\n").unwrap();
    fs::write(root.join("edited.txt"), "before\n").unwrap();
    fs::write(root.join("link"), "a file\n").unwrap();
    let from = commit();

    // The moved file keeps its text, which git would call a rename; the new name has a
    // space and a letter that is not ASCII, which git quotes without `-z`.
    fs::remove_file(root.join("old.txt")).unwrap();
    fs::write(root.join("new é.txt"), "the same text\n").unwrap();
    fs::write(root.join("edited.txt"), "after\n").unwrap();
    fs::remove_file(root.join("link")).unwrap();
    std::os::unix::fs::symlink("edited.txt", root.join("link")).unwrap();
    let to = commit();

    let repo = Repo::open(root).unwrap();
    let changed: Vec<(Change, String)> = repo
        .changed_paths(&from, &to)
        .unwrap()
        .into_iter()
        .map(|changed| (changed.change, changed.path))
        .collect();
    assert_eq!(
        changed,
        [
            (Change::Modified, "edited.txt".to_owned()),
            (Change::TypeChanged, "link".to_owned()),
            (Change::Added, "new é.txt".to_owned()),
            (Change::Deleted, "old.txt".to_owned()),
        ]
    );
    assert!(repo.changed_paths(&to, &to).unwrap().is_empty());

    // A submodule added: a gitlink, which no file list holds.
    let gitlink = format!("160000,{to},vendor/sub");
    git(root, &["update-index", "--add", "--cacheinfo", &gitlink]).unwrap();
    git(root, &["commit", "--quiet", "--message", "sub"]).unwrap();
    let with_sub = repo.head().unwrap().unwrap();
    assert!(
        repo.changed_paths(&to, &with_sub).unwrap().is_empty(),
        "a submodule is left out"
    );

    let named = repo.changed_paths("HEAD~1", &to).unwrap_err();
    assert!(matches!(named, Error::BadRequest(_)), "{named:?}");
}

/// A push sends every commit, so a file one of them adds and a later one deletes is told, as is
/// a submodule.
#[test]
fn changed_with_submodules_tells_what_each_commit_changed() {
    let dir = TempDir::new("repo-changed-each");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();
    git(root, &["config", "user.name", "Postil Test"]).unwrap();
    git(
        root,
        &["config", "user.email", "postil-test@example.invalid"],
    )
    .unwrap();

    let commit = || {
        git(root, &["add", "--all"]).unwrap();
        git(root, &["commit", "--quiet", "--message", "c"]).unwrap();
        Repo::open(root).unwrap().head().unwrap().unwrap()
    };

    fs::write(root.join("kept.txt"), "one\n").unwrap();
    let from = commit();
    fs::write(root.join("secret.pem"), "key\n").unwrap();
    commit();
    fs::remove_file(root.join("secret.pem")).unwrap();
    fs::write(root.join("kept.txt"), "two\n").unwrap();
    let to = commit();

    let repo = Repo::open(root).unwrap();
    assert_eq!(repo.changed_paths(&from, &to).unwrap().len(), 1);

    let changed = repo.changed_with_submodules(&from, &to).unwrap();
    assert!(
        changed.contains(&("kept.txt".to_owned(), false)),
        "{changed:?}"
    );
    assert!(
        changed.contains(&("secret.pem".to_owned(), false)),
        "{changed:?}"
    );

    let gitlink = format!("160000,{to},vendor/sub");
    git(root, &["update-index", "--add", "--cacheinfo", &gitlink]).unwrap();
    git(root, &["commit", "--quiet", "--message", "sub"]).unwrap();
    let with_sub = repo.head().unwrap().unwrap();
    let changed = repo.changed_with_submodules(&to, &with_sub).unwrap();
    assert!(
        changed.contains(&("vendor/sub".to_owned(), true)),
        "{changed:?}"
    );

    let named = repo.changed_with_submodules("HEAD~1", &to).unwrap_err();
    assert!(matches!(named, Error::BadRequest(_)), "{named:?}");
}

#[test]
fn grep_searches_new_files_after_the_tracked_ones_and_no_ignored_one() {
    let dir = TempDir::new("repo-grep-new");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join(".gitignore"), "*.log\n").unwrap();
    fs::write(root.join("tracked.log"), "needle\n").unwrap();
    fs::write(root.join("z.txt"), "needle\n").unwrap();
    git(root, &["add", "--force", "--all"]).unwrap();
    // A name that would be a glob, one git would quote, and one in a folder of its own.
    for name in ["a*.txt", "ab.txt", "é.txt", "sub/new.rs", "ignored.log"] {
        fs::write(root.join(name), "a needle\n").unwrap();
    }
    let repo = Repo::open(root).unwrap();
    let found = |glob| {
        let matches = repo.grep("needle", true, false, glob).unwrap();
        matches
            .into_iter()
            .map(|found| found.path)
            .collect::<Vec<_>>()
    };

    // A tracked file is searched though an ignore rule matches it, and each file once.
    assert_eq!(
        found(None),
        [
            "tracked.log",
            "z.txt",
            "a*.txt",
            "ab.txt",
            "sub/new.rs",
            "é.txt"
        ]
    );
    assert_eq!(found(Some("*.rs")), ["sub/new.rs"]);
    assert_eq!(found(Some("sub")), ["sub/new.rs"]);
    assert_eq!(found(Some("*.log")), ["tracked.log"]);

    // A setting git refuses `--untracked` beside.
    git(root, &["config", "submodule.recurse", "true"]).unwrap();
    assert_eq!(found(Some("*.rs")), ["sub/new.rs"]);

    // More new files than one git is given, and never more matches than are shown.
    for number in 0..MAX_GREP_PATHS {
        fs::write(root.join(format!("many-{number}.txt")), "other\n").unwrap();
    }
    fs::write(root.join("zz.txt"), "the last needle\n").unwrap();
    assert_eq!(found(None).len(), 7);
    assert_eq!(
        repo.grep("other", true, false, None).unwrap().len(),
        MAX_SEARCH_MATCHES
    );
}

#[test]
fn grep_keeps_paths_whole_caps_its_matches_and_refuses_a_bad_expression() {
    let dir = TempDir::new("repo-grep");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();

    // Names git quotes without `-z` (a letter that is not ASCII) or that hold the field
    // separator git uses without it (a colon).
    fs::write(root.join("café.rs"), "let needle = 1;\n").unwrap();
    fs::write(root.join("a:b.txt"), "x\nneedle: here\n").unwrap();
    let many = "needle\n".repeat(MAX_SEARCH_MATCHES + 50);
    fs::write(root.join("many.txt"), &many).unwrap();
    git(root, &["add", "--all"]).unwrap();
    let repo = Repo::open(root).unwrap();

    let found = repo.grep("needle", true, false, Some("*.rs")).unwrap();
    assert_eq!(
        found,
        [SearchMatch {
            path: "café.rs".to_owned(),
            line: 1,
            column: 5,
            text: "let needle = 1;".to_owned(),
        }]
    );
    // A newline in a path, which `-z` writes as it is.
    fs::write(root.join("new\nline.txt"), "a needle\n").unwrap();
    git(root, &["add", "--all"]).unwrap();
    let newline = repo.grep("a needle", true, false, None).unwrap();
    assert_eq!(newline.len(), 1, "{newline:?}");
    assert_eq!(newline[0].path, "new\nline.txt");

    let colon = repo.grep("needle:", true, false, None).unwrap();
    assert_eq!(colon.len(), 1);
    assert_eq!((colon[0].path.as_str(), colon[0].line), ("a:b.txt", 2));

    let capped = repo.grep("NEEDLE", false, false, None).unwrap();
    assert_eq!(capped.len(), MAX_SEARCH_MATCHES);

    assert_eq!(repo.grep("absent", true, false, None).unwrap(), []);

    let bad = repo.grep("(", true, true, None).unwrap_err();
    assert!(matches!(bad, Error::BadRequest(_)), "{bad:?}");
    let bad = repo.grep("a{99999}", true, true, None).unwrap_err();
    assert!(matches!(bad, Error::BadRequest(_)), "{bad:?}");
    let empty = repo.grep("", true, false, None).unwrap_err();
    assert!(matches!(empty, Error::BadRequest(_)), "{empty:?}");

    // A broken repository fails git as fatally (128), but is no fault of the query.
    fs::write(root.join(".git/index"), "not an index").unwrap();
    let broken = repo.grep("needle", true, false, None).unwrap_err();
    assert!(matches!(broken, Error::Git { .. }), "{broken:?}");
}

/// A tracked file git cannot read leaves the search incomplete: with no match found, that
/// is an error that names the file, not a claim that nothing matched.
#[test]
fn a_search_that_could_not_read_a_file_and_found_nothing_says_so() {
    use std::os::unix::fs::PermissionsExt as _;
    if crate::testing::skip_as_root() {
        return;
    }

    let dir = TempDir::new("repo-grep-unreadable");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();
    fs::create_dir(root.join("locked")).unwrap();
    fs::write(root.join("locked/b.txt"), "hay\n").unwrap();
    fs::write(root.join("a.txt"), "hay\n").unwrap();
    git(root, &["add", "--all"]).unwrap();
    let repo = Repo::open(root).unwrap();

    let locked = root.join("locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

    let missing = repo.grep("absent", true, false, None);
    let found = repo.grep("hay", true, false, None);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

    let error = missing.unwrap_err();
    assert!(matches!(error, Error::Git { .. }), "{error:?}");
    assert!(error.to_string().contains("b.txt"), "{error}");

    // What it did find is still worth showing.
    let found = found.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, "a.txt");

    // Nor does a new file that cannot be read hide a match in a tracked one, or the reverse.
    let secret = root.join("secret.txt");
    fs::write(&secret, "hay\n").unwrap();
    fs::write(root.join("new.txt"), "straw\n").unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let [in_tracked, in_new, missing] =
        ["hay", "straw", "absent"].map(|query| repo.grep(query, true, false, None));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o644)).unwrap();

    assert_eq!(in_tracked.unwrap()[0].path, "a.txt");
    assert_eq!(in_new.unwrap()[0].path, "new.txt");
    assert!(matches!(missing.unwrap_err(), Error::Git { .. }));
}

/// More of git's warnings than the message keeps (64 KiB) are still read to the end: a
/// pipe closed early would kill git at its next warning, and lose what it found.
#[test]
fn a_search_past_a_flood_of_warnings_still_finds_its_matches() {
    use std::os::unix::fs::PermissionsExt as _;
    if crate::testing::skip_as_root() {
        return;
    }

    let dir = TempDir::new("repo-grep-flood");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();
    fs::create_dir(root.join("locked")).unwrap();

    // Each unreadable file is a warning of about 200 bytes: 600 of them pass 64 KiB.
    let long = "x".repeat(160);
    for n in 0..600 {
        fs::write(root.join(format!("locked/{long}{n}.txt")), "hay\n").unwrap();
    }
    fs::write(root.join("z.txt"), "hay\n").unwrap();
    git(root, &["add", "--all"]).unwrap();
    let repo = Repo::open(root).unwrap();

    let locked = root.join("locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

    let found = repo.grep("hay", true, false, None);
    let missing = repo.grep("absent", true, false, None);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

    let found = found.unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].path, "z.txt");

    // With nothing found, git's words are the error: as much of them as is kept.
    let Err(Error::Git { stderr, .. }) = missing else {
        panic!("{missing:?}");
    };
    assert_eq!(stderr.len(), 64 * 1024);
}

/// Only git's last fatal line is read for words about the query: a warning, or a path in a
/// message about the repository, may hold them too.
#[test]
fn only_git_s_fatal_line_says_a_search_s_query_was_at_fault() {
    assert!(names_the_query(
        "fatal: command line, 'a(': Unmatched ( or \\(\n"
    ));
    assert!(names_the_query(
        "warning: could not open x\nfatal: ../y: '../y' is outside repository at '/r'\n"
    ));
    assert!(!names_the_query(
        "warning: in /src/regex-engine/pattern.c\nfatal: index file corrupt\n"
    ));
    assert!(!names_the_query("error: unable to read the regex cache\n"));
}

/// A commit the repository does not have is told apart from a repository git cannot read:
/// only the first is `NoSuchCommit`.
#[test]
fn a_commit_gone_is_no_such_commit_and_a_repository_gone_is_git_s_error() {
    let dir = TempDir::new("repo-files-at");
    init_repo(dir.path());
    fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    let repo = Repo::open(dir.path()).unwrap();
    repo.commit_all("first").unwrap();

    let head = repo.head().unwrap().unwrap();
    assert!(repo.files_at(&head).unwrap().contains("a.txt"));

    let gone = repo
        .files_at("0123456789012345678901234567890123456789")
        .unwrap_err();
    assert!(matches!(gone, Error::NoSuchCommit { .. }), "{gone:?}");

    fs::rename(dir.path().join(".git"), dir.path().join("moved")).unwrap();
    let unread = repo
        .files_at("1123456789012345678901234567890123456789")
        .unwrap_err();
    assert!(matches!(unread, Error::Git { .. }), "{unread:?}");
}

/// A three-way apply merges into the working tree's tracked changes; one git cannot read
/// is no conflict of the patch's, and is told apart from one. Nothing is applied.
#[test]
fn a_three_way_apply_that_cannot_read_the_working_tree_says_so_apart_from_a_conflict() {
    use std::os::unix::fs::PermissionsExt as _;
    if crate::testing::skip_as_root() {
        return;
    }

    let dir = TempDir::new("repo-apply-three-way");
    let root = dir.path();
    init_repo(root);
    fs::write(root.join("a.txt"), "one\n").unwrap();
    fs::write(root.join("secret.txt"), "mine\n").unwrap();
    let repo = Repo::open(root).unwrap();
    repo.commit_all("first").unwrap();
    let fork = repo.head().unwrap().unwrap();

    fs::write(root.join("a.txt"), "two\n").unwrap();
    repo.commit_all("second").unwrap();
    let tip = repo.head().unwrap().unwrap();
    git(root, &["reset", "--hard", "--quiet", &fork]).unwrap();

    // A tracked file changed and then made unreadable.
    fs::write(root.join("secret.txt"), "changed\n").unwrap();
    fs::set_permissions(root.join("secret.txt"), fs::Permissions::from_mode(0o000)).unwrap();
    let refused = repo.apply_three_way(&fork, &tip);
    fs::set_permissions(root.join("secret.txt"), fs::Permissions::from_mode(0o644)).unwrap();

    let error = refused.unwrap_err();
    assert!(matches!(error, Error::ReadWorkingTree { .. }), "{error:?}");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "one\n");

    repo.apply_three_way(&fork, &tip).unwrap();
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "two\n");
}

/// The file an earlier apply made is untracked until the engineer adds it: another thread that
/// adds the same one merges with it, and does not refuse the whole patch.
#[test]
fn a_three_way_apply_merges_with_an_untracked_file() {
    let dir = TempDir::new("repo-apply-untracked");
    let root = dir.path();
    init_repo(root);
    fs::write(root.join("a.txt"), "one\n").unwrap();
    let repo = Repo::open(root).unwrap();
    let fork = repo.commit_all("first").unwrap();

    fs::write(root.join("a.txt"), "two\n").unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(root.join("tests/new é.txt"), "theirs\n").unwrap();
    fs::write(root.join("tests/other.txt"), "other\n").unwrap();
    let tip = repo.commit_all("second").unwrap();
    git(root, &["reset", "--hard", "--quiet", &fork]).unwrap();

    fs::create_dir_all(root.join("tests")).unwrap();
    let new = root.join("tests/new é.txt");
    fs::write(&new, "mine\n").unwrap();
    let clashes = repo.apply_three_way(&fork, &tip).unwrap();
    assert_eq!(clashes.conflicts, ["tests/new é.txt"]);
    assert_eq!(clashes.kept, [""; 0]);

    let merged = fs::read_to_string(&new).unwrap();
    assert!(
        merged.contains("<<<<<<<") && merged.contains("mine\n") && merged.contains("theirs\n"),
        "{merged}"
    );

    let read = |name: &str| fs::read_to_string(root.join(name)).unwrap();
    assert_eq!(read("a.txt"), "two\n");
    assert_eq!(read("tests/other.txt"), "other\n");

    let staged = git(root, &["diff", "--cached", "--name-only"]).unwrap();
    assert_eq!(staged, "", "the engineer's index stays");

    // The same text on both sides is no conflict.
    fs::write(root.join("a.txt"), "one\n").unwrap();
    fs::write(&new, "theirs\n").unwrap();
    assert_eq!(
        repo.apply_three_way(&fork, &tip).unwrap(),
        Clashes::default()
    );
    assert_eq!(fs::read_to_string(&new).unwrap(), "theirs\n");
}

/// git writes a rename over a file that has its new name, and says it applied cleanly: the
/// engineer's file is merged with instead, whether they added it or not.
#[test]
fn a_three_way_apply_renames_nothing_over_the_engineer_s_file() {
    let dir = TempDir::new("repo-apply-rename");
    let root = dir.path();
    init_repo(root);
    let text = "a\nb\nc\nd\ne\nf\ng\nh\n";
    fs::write(root.join("old.txt"), text).unwrap();
    let repo = Repo::open(root).unwrap();
    let fork = repo.commit_all("first").unwrap();

    git(root, &["mv", "old.txt", "new.txt"]).unwrap();
    fs::write(root.join("new.txt"), text.replace("h\n", "thread\n")).unwrap();
    let tip = repo.commit_all("second").unwrap();

    for tracked in [false, true] {
        git(root, &["reset", "--hard", "--quiet", &fork]).unwrap();
        fs::write(root.join("new.txt"), "mine\n").unwrap();
        if tracked {
            git(root, &["add", "new.txt"]).unwrap();
        }

        let clashes = repo.apply_three_way(&fork, &tip).unwrap();
        assert_eq!(clashes.conflicts, ["new.txt"], "tracked: {tracked}");
        let merged = fs::read_to_string(root.join("new.txt")).unwrap();
        assert!(
            merged.contains("mine\n") && merged.contains("thread\n"),
            "{merged}"
        );
        assert!(!root.join("old.txt").exists());
        fs::remove_file(root.join("new.txt")).unwrap();
    }

    // With nothing in its way it is a rename, which takes the engineer's edits along.
    git(root, &["reset", "--hard", "--quiet", &fork]).unwrap();
    fs::write(root.join("old.txt"), text.replace("a\n", "mine\n")).unwrap();
    let clashes = repo.apply_three_way(&fork, &tip).unwrap();
    assert_eq!(clashes, Clashes::default());
    let merged = fs::read_to_string(root.join("new.txt")).unwrap();
    assert_eq!(
        merged,
        text.replace("a\n", "mine\n").replace("h\n", "thread\n")
    );

    // A new case is a name that is taken, on a disk that ignores case, whether the thread
    // edited the file as well or not.
    for (edit, mine) in [("h\n", "a\n"), ("thread\n", "a\n"), ("thread\n", "mine\n")] {
        git(root, &["reset", "--hard", "--quiet", &fork]).unwrap();
        drop(fs::remove_file(root.join("new.txt")));
        git(root, &["mv", "old.txt", "Old.txt"]).unwrap();
        fs::write(root.join("Old.txt"), text.replace("h\n", edit)).unwrap();
        let cased = repo.commit_all("cased").unwrap();

        git(root, &["reset", "--hard", "--quiet", &fork]).unwrap();
        fs::write(root.join("old.txt"), text.replace("a\n", mine)).unwrap();
        let clashes = repo.apply_three_way(&fork, &cased).unwrap();
        assert_eq!(clashes, Clashes::default(), "{edit}{mine}");

        let found: Vec<_> = fs::read_dir(root)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.eq_ignore_ascii_case("old.txt"))
            .collect();
        assert_eq!(found, ["Old.txt"]);
        assert_eq!(
            fs::read_to_string(root.join("Old.txt")).unwrap(),
            text.replace("h\n", edit).replace("a\n", mine)
        );
    }
}

/// git cannot mark a conflict in a binary file, nor merge one with a symbolic link.
#[test]
fn a_three_way_apply_keeps_the_engineer_s_where_nothing_can_be_merged() {
    let dir = TempDir::new("repo-apply-binary");
    let root = dir.path();
    init_repo(root);
    fs::write(root.join("a.txt"), "one\n").unwrap();
    let repo = Repo::open(root).unwrap();
    let fork = repo.commit_all("first").unwrap();

    fs::write(root.join("new.png"), b"\0theirs").unwrap();
    let tip = repo.commit_all("second").unwrap();

    std::os::unix::fs::symlink("a.txt", root.join("link")).unwrap();
    let linked = repo.commit_all("third").unwrap();
    git(root, &["reset", "--hard", "--quiet", &fork]).unwrap();

    fs::write(root.join("new.png"), b"\0mine").unwrap();
    let clashes = repo.apply_three_way(&fork, &tip).unwrap();
    assert_eq!(clashes.kept, ["new.png"]);
    assert_eq!(clashes.conflicts, [""; 0]);
    assert_eq!(fs::read(root.join("new.png")).unwrap(), b"\0mine");

    fs::write(root.join("link"), "mine\n").unwrap();
    let refused = repo.apply_three_way(&tip, &linked);
    let link = |refused: &Result<Clashes>| matches!(refused, Err(Error::Git { stderr, .. }) if stderr.contains("symbolic link"));
    assert!(link(&refused), "{refused:?}");
    assert_eq!(fs::read_to_string(root.join("link")).unwrap(), "mine\n");

    git(root, &["reset", "--hard", "--quiet", &linked]).unwrap();
    git(root, &["mv", "link", "moved"]).unwrap();
    let moved = repo.commit_all("fourth").unwrap();

    git(root, &["reset", "--hard", "--quiet", &linked]).unwrap();
    fs::write(root.join("moved"), "mine\n").unwrap();
    git(root, &["add", "moved"]).unwrap();

    let refused = repo.apply_three_way(&linked, &moved);
    assert!(link(&refused), "{refused:?}");
    assert_eq!(fs::read_to_string(root.join("moved")).unwrap(), "mine\n");
}

/// git removes the files it changes before it writes any, and only then finds a folder where a
/// file goes: the engineer's edits would go with them. Both ways to apply refuse first.
#[test]
fn an_apply_into_a_folder_s_or_a_file_s_place_is_refused_before_anything_is_written() {
    let dir = TempDir::new("repo-apply-room");
    let root = dir.path();
    init_repo(root);
    let text = "a\nb\nc\nd\ne\nf\ng\nh\n";
    fs::write(root.join("z.txt"), text).unwrap();
    fs::create_dir_all(root.join("old/in")).unwrap();
    fs::write(root.join("old/in/one.txt"), "one\n").unwrap();
    let repo = Repo::open(root).unwrap();
    let fork = repo.commit_all("first").unwrap();

    let commit = |write: &dyn Fn()| {
        git(root, &["reset", "--hard", "--quiet", &fork]).unwrap();
        fs::write(root.join("z.txt"), text.replace("h\n", "thread\n")).unwrap();
        write();
        let tip = repo.commit_all("tip").unwrap();
        git(root, &["reset", "--hard", "--quiet", &fork]).unwrap();

        tip
    };

    let mine = text.replace("a\n", "mine\n");
    let refused = |tip: &str, why: &str| {
        for result in [
            repo.apply(&fork, tip),
            repo.apply_three_way(&fork, tip).map(drop),
        ] {
            assert!(
                matches!(&result, Err(Error::Git { stderr, .. }) if stderr.contains(why)),
                "{result:?}"
            );
            assert_eq!(fs::read_to_string(root.join("z.txt")).unwrap(), mine);
        }
    };

    let into = commit(&|| {
        fs::create_dir(root.join("n")).unwrap();
        fs::write(root.join("n/x.txt"), "x\n").unwrap();
    });
    fs::write(root.join("z.txt"), &mine).unwrap();
    fs::write(root.join("n"), "mine\n").unwrap();
    refused(&into, "needs a folder");
    assert_eq!(fs::read_to_string(root.join("n")).unwrap(), "mine\n");
    fs::remove_file(root.join("n")).unwrap();

    let onto = commit(&|| fs::write(root.join("n"), "n\n").unwrap());
    fs::write(root.join("z.txt"), &mine).unwrap();
    fs::create_dir(root.join("n")).unwrap();
    fs::write(root.join("n/y.txt"), "mine\n").unwrap();
    refused(&onto, "is a folder here");
    assert_eq!(fs::read_to_string(root.join("n/y.txt")).unwrap(), "mine\n");
    fs::remove_dir_all(root.join("n")).unwrap();

    // The thread's own file in place of a folder it removes fits, unless more is in it.
    let instead = commit(&|| {
        fs::remove_dir_all(root.join("old")).unwrap();
        fs::write(root.join("old"), "file\n").unwrap();
    });
    fs::write(root.join("z.txt"), &mine).unwrap();
    for more in ["old/in/two.txt", "old/empty/"] {
        if let Some(empty) = more.strip_suffix('/') {
            fs::create_dir(root.join(empty)).unwrap();
            refused(&instead, "is a folder here");
            fs::remove_dir(root.join(empty)).unwrap();
        } else {
            fs::write(root.join(more), "mine\n").unwrap();
            refused(&instead, "is a folder here");
            fs::remove_file(root.join(more)).unwrap();
        }
    }

    repo.apply(&fork, &instead).unwrap();
    assert_eq!(fs::read_to_string(root.join("old")).unwrap(), "file\n");

    // And the other way round, a folder in place of a file it removes.
    let back = commit(&|| {
        fs::remove_file(root.join("z.txt")).unwrap();
        fs::create_dir(root.join("z.txt")).unwrap();
        fs::write(root.join("z.txt/in.txt"), "in\n").unwrap();
    });
    repo.apply(&fork, &back).unwrap();
    assert_eq!(
        fs::read_to_string(root.join("z.txt/in.txt")).unwrap(),
        "in\n"
    );
}

/// No copy is made of a pipe, which would be read until someone writes to it.
#[test]
fn an_apply_over_a_pipe_is_refused() {
    let dir = TempDir::new("repo-apply-pipe");
    let root = dir.path();
    init_repo(root);
    fs::write(root.join("a.txt"), "one\n").unwrap();
    let repo = Repo::open(root).unwrap();
    let fork = repo.commit_all("first").unwrap();

    fs::write(root.join("a.txt"), "two\n").unwrap();
    let tip = repo.commit_all("second").unwrap();

    fs::remove_file(root.join("a.txt")).unwrap();
    let mut mkfifo = std::process::Command::new("mkfifo");
    assert!(mkfifo.arg(root.join("a.txt")).status().unwrap().success());

    let piped = repo.keep(&repo.file_changes(&fork, &tip).unwrap());
    assert!(matches!(piped, Err(Error::ReadWorkingTree { .. })));
}

/// git removes the files it changes before it writes any. One it cannot write stops it halfway,
/// and then all are as they were, with the engineer's edits.
#[test]
fn an_apply_git_fails_halfway_puts_every_file_back() {
    use std::os::unix::fs::PermissionsExt as _;
    if crate::testing::skip_as_root() {
        return;
    }

    let dir = TempDir::new("repo-apply-undo");
    let root = dir.path();
    init_repo(root);
    let text = "a\nb\nc\nd\ne\nf\ng\nh\n";
    let path = |name: &str| root.join(name);
    for name in ["a.txt", "gone.txt", "z.txt", "ro/in.txt"] {
        fs::create_dir_all(path("ro")).unwrap();
        fs::write(path(name), text).unwrap();
    }
    fs::create_dir_all(path("old/in")).unwrap();
    fs::write(path("old/in/one.txt"), text).unwrap();
    std::os::unix::fs::symlink("a.txt", path("link")).unwrap();
    let repo = Repo::open(root).unwrap();
    let fork = repo.commit_all("first").unwrap();

    let edited = text.replace("h\n", "thread\n");
    fs::write(path("a.txt"), &edited).unwrap();
    fs::write(path("z.txt"), &edited).unwrap();
    fs::remove_file(path("gone.txt")).unwrap();
    fs::remove_file(path("link")).unwrap();
    std::os::unix::fs::symlink("z.txt", path("link")).unwrap();
    fs::remove_dir_all(path("old")).unwrap();
    fs::write(path("old"), "a file now\n").unwrap();
    for folder in ["made/deep", "empty"] {
        fs::create_dir_all(path(folder)).unwrap();
        fs::write(path(folder).join("new.txt"), "new\n").unwrap();
    }
    fs::write(path("ro/new.txt"), "new\n").unwrap();
    let tip = repo.commit_all("second").unwrap();
    git(root, &["reset", "--hard", "--quiet", &fork]).unwrap();

    let mine = text.replace("a\n", "mine\n");
    fs::write(path("a.txt"), &mine).unwrap();
    fs::write(path("z.txt"), &mine).unwrap();
    fs::create_dir(path("empty")).unwrap();
    fs::set_permissions(path("z.txt"), fs::Permissions::from_mode(0o755)).unwrap();

    // Each on its own: a second failure would clear what the first left.
    for three_way in [false, true] {
        fs::set_permissions(path("ro"), fs::Permissions::from_mode(0o555)).unwrap();
        let result = if three_way {
            repo.apply_three_way(&fork, &tip).map(drop)
        } else {
            repo.apply(&fork, &tip)
        };
        fs::set_permissions(path("ro"), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(
            matches!(&result, Err(Error::Git { stderr, .. }) if stderr.contains("ro/new.txt")),
            "{result:?}"
        );
        for name in ["a.txt", "z.txt"] {
            assert_eq!(fs::read_to_string(path(name)).unwrap(), mine, "{name}");
        }

        let mode = fs::metadata(path("z.txt")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        assert_eq!(fs::read_to_string(path("gone.txt")).unwrap(), text);
        assert_eq!(fs::read_link(path("link")).unwrap(), Path::new("a.txt"));
        assert_eq!(fs::read_to_string(path("old/in/one.txt")).unwrap(), text);
        assert!(!path("made").exists());
        assert_eq!(fs::read_dir(path("empty")).unwrap().count(), 0);

        let scratch = repo.postil_dir().join("apply");
        let left: Vec<_> = fs::read_dir(scratch).unwrap().collect();
        assert_eq!(left.len(), 0, "{left:?}");
    }

    // A file locked in the Finder cannot be removed, but its copy can.
    #[cfg(target_os = "macos")]
    {
        let lock = |flag: &str| {
            let mut chflags = std::process::Command::new("chflags");
            let status = chflags.arg(flag).arg(path("a.txt")).status().unwrap();
            assert!(status.success());
        };

        lock("uchg");
        let refused = repo.apply(&fork, &tip);
        lock("nouchg");
        assert!(matches!(refused, Err(Error::Git { .. })), "{refused:?}");
        assert_eq!(fs::read_to_string(path("a.txt")).unwrap(), mine);
        assert_eq!(fs::read_to_string(path("z.txt")).unwrap(), mine);

        let left = fs::read_dir(repo.postil_dir().join("apply")).unwrap();
        assert_eq!(left.count(), 0);
    }

    // What stood in the way gone, it applies, and leaves no copies either.
    repo.apply(&fork, &tip).unwrap();
    assert_eq!(
        fs::read_to_string(path("z.txt")).unwrap(),
        mine.replace("h\n", "thread\n")
    );
    assert_eq!(
        fs::read_dir(repo.postil_dir().join("apply"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn parse_grep_line_needs_all_four_fields() {
    let found = parse_grep_line(b"a b\x003\x007\x00text: with\x00nul\n").unwrap();
    assert_eq!(
        (
            found.path.as_str(),
            found.line,
            found.column,
            found.text.as_str()
        ),
        ("a b", 3, 7, "text: with\u{0}nul")
    );

    assert!(parse_grep_line(b"path\x003\n").is_none());
    assert!(parse_grep_line(b"\x003\x007\x00t\n").is_none());
    assert!(parse_grep_line(b"p\x00x\x007\x00t\n").is_none());

    let long = [b"p\x001\x001\x00".as_slice(), "é".repeat(400).as_bytes()].concat();
    assert_eq!(parse_grep_line(&long).unwrap().text.chars().count(), 300);

    // A match past the cut is still in the text.
    let far = format!("p\x001\x00{}\x00{}needle", 2 * 400 + 1, "é".repeat(400));
    let text = parse_grep_line(far.as_bytes()).unwrap().text;
    assert_eq!(text, format!("{}needle", "é".repeat(75)));
}

/// A file git could not merge is told from one only edited, whichever sides changed it; one both
/// sides deleted is gone.
#[test]
fn an_unmerged_file_has_a_status_of_its_own() {
    for xy in ["UU", "AA", "AU", "UA", "UD", "DU"] {
        assert_eq!(status_code(xy), "U", "{xy}");
    }

    assert_eq!(status_code("DD"), "D");
    assert_eq!(status_code("AM"), "A");
    assert_eq!(status_code(" M"), "M");
}

#[test]
fn statuses_list_a_rename_s_source_as_deleted_in_either_column() {
    let dir = TempDir::new("repo-file-statuses");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();
    git(root, &["config", "user.name", "Postil Test"]).unwrap();
    git(
        root,
        &["config", "user.email", "postil-test@example.invalid"],
    )
    .unwrap();

    // A source name whose third byte is inside a character: read as an entry of its own,
    // it was once sliced there and panicked.
    fs::write(root.join("aé.txt"), "the same text\n").unwrap();
    fs::write(root.join("staged.txt"), "staged text\n").unwrap();
    fs::write(root.join("kept.txt"), "kept\n").unwrap();
    git(root, &["add", "--all"]).unwrap();
    git(root, &["commit", "--quiet", "--message", "c"]).unwrap();

    // ` R`: moved in the working tree, the new name added with `add -N`.
    fs::rename(root.join("aé.txt"), root.join("b.txt")).unwrap();
    git(root, &["add", "-N", "b.txt"]).unwrap();
    // `R `: a staged rename.
    git(root, &["mv", "staged.txt", "moved.txt"]).unwrap();
    fs::write(root.join("kept.txt"), "edited\n").unwrap();
    fs::write(root.join("new.txt"), "new\n").unwrap();

    let statuses = Repo::open(root).unwrap().files_and_statuses().unwrap().1;
    let mut found: Vec<(&str, &str)> = statuses
        .iter()
        .map(|(path, code)| (path.as_str(), code.as_str()))
        .collect();
    found.sort_unstable();
    assert_eq!(
        found,
        [
            ("aé.txt", "D"),
            ("b.txt", "R"),
            ("kept.txt", "M"),
            ("moved.txt", "R"),
            ("new.txt", "?"),
            ("staged.txt", "D"),
        ]
    );
}

#[test]
fn resolve_commit_gives_the_full_id_or_none_for_a_commit_the_repository_lacks() {
    let dir = TempDir::new("repo-resolve-commit");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();
    git(root, &["config", "user.name", "Postil Test"]).unwrap();
    git(
        root,
        &["config", "user.email", "postil-test@example.invalid"],
    )
    .unwrap();

    git(
        root,
        &["commit", "--quiet", "--allow-empty", "--message", "c"],
    )
    .unwrap();

    let repo = Repo::open(root).unwrap();
    let head = repo.head().unwrap().unwrap();

    assert_eq!(repo.resolve_commit(&head[..7]).unwrap(), Some(head.clone()));
    let missing = "0".repeat(head.len());
    assert_eq!(repo.resolve_commit(&missing).unwrap(), None);

    let tree = git(root, &["rev-parse", "HEAD^{tree}"]).unwrap();
    let tree = repo.resolve_commit(tree.trim_end()).unwrap_err();
    assert!(matches!(tree, Error::Git { .. }), "not a commit: {tree:?}");
    let named = repo.resolve_commit("--all").unwrap_err();
    assert!(matches!(named, Error::BadRequest(_)), "{named:?}");
}

/// With `log.showSignature` set, `git log` writes what it makes of each signed commit's
/// signature before the commit, on standard output: those lines are no commits.
#[test]
fn commits_between_lists_signed_commits_alone_whatever_the_config() {
    let dir = TempDir::new("repo-commits-signed");
    let root = dir.path().join("repo");
    fs::create_dir(&root).unwrap();

    let key = dir.path().join("key");
    let made = Command::new("ssh-keygen")
        .args(["-t", "ed25519", "-N", "", "-q", "-f"])
        .arg(&key)
        .status();
    if !made.is_ok_and(|status| status.success()) {
        eprintln!("skipped: no ssh-keygen to make a signing key with");

        return;
    }

    let public = fs::read_to_string(key.with_extension("pub")).unwrap();
    let signers = dir.path().join("signers");
    fs::write(&signers, format!("postil-test@example.invalid {public}")).unwrap();

    git(&root, &["init", "--quiet"]).unwrap();
    for (name, value) in [
        ("user.name", "Postil Test"),
        ("user.email", "postil-test@example.invalid"),
        ("gpg.format", "ssh"),
        // Not the signing program of the engineer's own config, which has no such key.
        ("gpg.ssh.program", "ssh-keygen"),
        ("user.signingKey", key.to_str().unwrap()),
        ("gpg.ssh.allowedSignersFile", signers.to_str().unwrap()),
        ("log.showSignature", "true"),
    ] {
        git(&root, &["config", name, value]).unwrap();
    }

    let repo = Repo::open(&root).unwrap();
    let signed = |message: &str| {
        let args = ["commit", "--quiet", "--allow-empty", "-S", "-m", message];
        git(&root, &args)
    };

    // A git that cannot sign with an ssh key (before 2.34) has nothing to show here.
    if let Err(error) = signed("first") {
        eprintln!("skipped: git cannot sign with an ssh key: {error}");

        return;
    }

    let commit = |message: &str| {
        signed(message).unwrap();
        repo.head().unwrap().unwrap()
    };

    let first = repo.head().unwrap().unwrap();
    commit("second");
    let third = commit("third");
    let listed = repo.commits_between(&first, &third, 5).unwrap();
    let subjects: Vec<&str> = listed
        .iter()
        .filter_map(|line| line.split_once(' '))
        .map(|(_, subject)| subject)
        .collect();
    assert_eq!(subjects, ["third", "second"], "{listed:?}");
}

#[test]
fn files_and_statuses_matches_files_across_renames_and_untracked() {
    let dir = TempDir::new("repo-files-and-statuses");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();
    git(root, &["config", "user.name", "Postil Test"]).unwrap();
    git(
        root,
        &["config", "user.email", "postil-test@example.invalid"],
    )
    .unwrap();

    fs::write(root.join("kept.txt"), "hello\n").unwrap();
    fs::write(root.join("old.txt"), "move me\n").unwrap();
    git(root, &["add", "."]).unwrap();
    git(root, &["commit", "--quiet", "--message", "init"]).unwrap();

    fs::write(root.join("kept.txt"), "changed\n").unwrap();
    fs::write(root.join("new.txt"), "untracked\n").unwrap();
    git(root, &["mv", "old.txt", "moved.txt"]).unwrap();

    let repo = Repo::open(root).unwrap();
    let expected_files = repo.files().unwrap();
    let (files, statuses) = repo.files_and_statuses().unwrap();
    assert_eq!(files, expected_files);

    let mut found: Vec<(&str, &str)> = statuses
        .iter()
        .map(|(path, code)| (path.as_str(), code.as_str()))
        .collect();
    found.sort_unstable();
    assert_eq!(
        found,
        [
            ("kept.txt", "M"),
            ("moved.txt", "R"),
            ("new.txt", "?"),
            ("old.txt", "D")
        ]
    );
}

#[test]
fn worktree_record_refuses_tampered_commondir_pointing_outside_common_dir() {
    let dir = TempDir::new("repo-tampered-commondir");
    let root = dir.path().join("repo");
    fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "--quiet"]).unwrap();
    git(&root, &["config", "user.name", "Postil Test"]).unwrap();
    git(
        &root,
        &["config", "user.email", "postil-test@example.invalid"],
    )
    .unwrap();

    fs::write(root.join("a.txt"), "one\n").unwrap();
    let repo = Repo::open(&root).unwrap();
    let fork = repo.commit_all("first").unwrap();

    let wt = dir.path().join("wt");
    repo.add_worktree(
        &wt,
        Checkout::New {
            branch: "postil/r1",
            fork: &fork,
        },
    )
    .unwrap();

    let record = repo.worktree_record(&wt).unwrap().unwrap();
    let fake_common = wt.join("evil-git");
    fs::create_dir_all(&fake_common).unwrap();
    fs::write(
        record.join("commondir"),
        format!("{}\n", fake_common.display()),
    )
    .unwrap();

    let err = repo.worktree_record(&wt).unwrap_err();
    assert!(matches!(err, Error::NotAWorktree { .. }), "{err:?}");
}

#[test]
fn commit_all_refuses_unmerged_conflicts_and_finishes_all_ours_merge_head() {
    let dir = TempDir::new("repo-commit-all-merge-safety");
    let root = dir.path();
    git(root, &["init", "--quiet"]).unwrap();
    git(root, &["config", "user.name", "Postil Test"]).unwrap();
    git(
        root,
        &["config", "user.email", "postil-test@example.invalid"],
    )
    .unwrap();

    fs::write(root.join("shared.txt"), "base\n").unwrap();
    let repo = Repo::open(root).unwrap();
    let base = repo.commit_all("base").unwrap();

    git(root, &["checkout", "--quiet", "-b", "feature"]).unwrap();
    fs::write(root.join("shared.txt"), "ours\n").unwrap();
    let ours = repo.commit_all("ours").unwrap();

    git(root, &["checkout", "--quiet", "-b", "upstream", &base]).unwrap();
    fs::write(root.join("shared.txt"), "theirs\n").unwrap();
    let theirs = repo.commit_all("theirs").unwrap();

    git(root, &["checkout", "--quiet", "feature"]).unwrap();
    // Start a conflicting merge: git exits non-zero and leaves MERGE_HEAD + unmerged entries.
    assert!(git(root, &["merge", &theirs]).is_err());
    assert!(repo.has_merge_head().unwrap());
    assert_eq!(repo.unmerged_paths().unwrap(), vec!["shared.txt"]);

    // `commit_all` MUST refuse rather than staging and committing `<<<<<<<` conflict markers.
    let err = repo.commit_all("snapshot").unwrap_err();
    assert!(
        err.to_string().contains("unresolved merge conflicts"),
        "{err}"
    );
    assert_eq!(repo.head().unwrap().as_deref(), Some(ours.as_str()));

    // Resolving completely in favor of `ours` leaves zero diff vs `HEAD` while `MERGE_HEAD`
    // remains on disk; `commit_all` must still finish the 2-parent merge commit.
    fs::write(root.join("shared.txt"), "ours\n").unwrap();
    git(root, &["add", "shared.txt"]).unwrap();
    assert_eq!(repo.unmerged_paths().unwrap(), Vec::<String>::new());
    assert!(repo.has_merge_head().unwrap());

    let merged = repo.commit_all("resolved merge").unwrap();
    assert_ne!(merged, ours);
    assert!(!repo.has_merge_head().unwrap());
    assert!(repo.is_ancestor(&ours, &merged).unwrap());
    assert!(repo.is_ancestor(&theirs, &merged).unwrap());
}

#[test]
fn fetch_pr_base_fetches_remote_branch_into_scoped_ref_and_rejects_bad_names() {
    let dir = TempDir::new("repo-fetch-pr-base");
    let remote_dir = dir.path().join("remote.git");
    let work_dir = dir.path().join("work");
    git(
        dir.path(),
        &["init", "--bare", "--quiet", remote_dir.to_str().unwrap()],
    )
    .unwrap();

    fs::create_dir_all(&work_dir).unwrap();
    git(&work_dir, &["init", "--quiet", "-b", "main"]).unwrap();
    git(&work_dir, &["config", "user.name", "Postil Test"]).unwrap();
    git(
        &work_dir,
        &["config", "user.email", "postil-test@example.invalid"],
    )
    .unwrap();

    fs::write(work_dir.join("a.txt"), "one\n").unwrap();
    let repo = Repo::open(&work_dir).unwrap();
    let main_oid = repo.commit_all("init").unwrap();

    git(
        &work_dir,
        &["remote", "add", "origin", remote_dir.to_str().unwrap()],
    )
    .unwrap();
    git(&work_dir, &["push", "--quiet", "origin", "main"]).unwrap();

    let path = std::env::var_os("PATH").unwrap_or_default();
    let fetched = repo.fetch_pr_base("origin", 162, "main", &path).unwrap();
    assert_eq!(fetched, main_oid);

    assert!(matches!(
        repo.fetch_pr_base("origin", 162, "--evil", &path),
        Err(Error::BadRequest(_))
    ));
    assert!(matches!(
        repo.fetch_pr_base("origin", 162, " ", &path),
        Err(Error::BadRequest(_))
    ));
}

#[test]
fn newest_base_is_the_upstream_only_when_it_adds_to_head() {
    let dir = TempDir::new("repo-newest-base");
    let remote_dir = dir.path().join("remote.git");
    let mine = dir.path().join("mine");
    let theirs = dir.path().join("theirs");

    let path = std::env::var_os("PATH").unwrap_or_default();
    let run = |at: &Path, args: &[&str]| git(at, args).unwrap();
    run(
        dir.path(),
        &["init", "--bare", "--quiet", remote_dir.to_str().unwrap()],
    );
    for at in [&mine, &theirs] {
        fs::create_dir_all(at).unwrap();
        run(at, &["init", "--quiet", "-b", "main"]);
        run(at, &["config", "user.name", "Postil Test"]);
        run(at, &["config", "user.email", "postil-test@example.invalid"]);
    }

    let repo = Repo::open(&mine).unwrap();
    assert_eq!(repo.newest_base(&path).unwrap(), None, "no commit yet");

    fs::write(mine.join("a.txt"), "one\n").unwrap();
    let first = repo.commit_all("first").unwrap();
    assert_eq!(
        repo.newest_base(&path).unwrap(),
        Some(first.clone()),
        "no remote"
    );

    let url = remote_dir.to_str().unwrap();
    run(&mine, &["remote", "add", "origin", url]);
    run(&mine, &["push", "--quiet", "origin", "main"]);

    // Someone else's merge lands on the remote.
    run(&theirs, &["pull", "--quiet", url, "main"]);
    fs::write(theirs.join("b.txt"), "two\n").unwrap();
    let merged = Repo::open(&theirs).unwrap().commit_all("second").unwrap();
    run(&theirs, &["push", "--quiet", url, "main"]);

    assert_eq!(repo.newest_base(&path).unwrap(), Some(merged.clone()));
    assert_eq!(repo.head().unwrap(), Some(first.clone()), "HEAD stays");
    assert_eq!(
        repo.remote_branch_commit("origin", "main").unwrap(),
        Some(merged.clone()),
        "what a pull request is compared with"
    );

    // The engineer switches to a branch at the same commit while the remote is asked.
    run(&mine, &["branch", "other"]);
    let switch = format!(
        "git -C '{}' checkout --quiet other; git-upload-pack",
        mine.display()
    );
    run(&mine, &["config", "remote.origin.uploadpack", &switch]);
    assert_eq!(
        repo.newest_base(&path).unwrap(),
        Some(first.clone()),
        "switched"
    );
    assert_eq!(repo.branch().unwrap(), "other", "the fetch ran the switch");
    run(&mine, &["config", "--unset", "remote.origin.uploadpack"]);

    run(&mine, &["checkout", "--quiet", "--detach"]);
    assert_eq!(
        repo.newest_base(&path).unwrap(),
        Some(first.clone()),
        "detached"
    );
    run(&mine, &["checkout", "--quiet", "main"]);

    // With a commit of the engineer's own the two have parted.
    fs::write(mine.join("c.txt"), "mine\n").unwrap();
    let own = repo.commit_all("own").unwrap();
    assert_eq!(repo.newest_base(&path).unwrap(), Some(own.clone()));

    run(&mine, &["reset", "--quiet", "--hard", "HEAD~1"]);
    fs::remove_dir_all(&remote_dir).unwrap();
    assert_eq!(
        repo.newest_base(&path).unwrap(),
        Some(merged),
        "the remote does not answer: as last fetched"
    );

    run(&mine, &["update-ref", "-d", "refs/remotes/origin/main"]);
    assert_eq!(
        repo.newest_base(&path).unwrap(),
        Some(first),
        "never fetched"
    );
}

#[test]
fn output_within_ends_git_at_the_time_given() {
    let dir = TempDir::new("repo-output-within");
    let args = ["-c", "alias.wait=!sleep 3", "wait"].map(OsStr::new);
    let mut command = git::git_command(dir.path(), git::Search::Here);
    command.args(args);
    let ended = git::output_within(command, &args, None, Duration::from_millis(200));
    assert!(
        matches!(&ended, Err(Error::Git { stderr, .. }) if stderr.contains("timed out")),
        "{ended:?}"
    );
}

/// A commit Postil writes names no issue to close, whatever the agent's or engineer's words
/// it quotes, code spans included: a commit message is no Markdown, and once merged into the
/// default branch GitHub would close what it names.
#[test]
fn a_commit_s_message_closes_no_issue() {
    let dir = TempDir::new("repo-commit-defused");
    init_repo(dir.path());
    let repo = Repo::open(dir.path()).unwrap();

    fs::write(dir.path().join("a.txt"), "one\n").unwrap();
    let message = "Postil R1: follow-up of R0\n\nWhoever fixes #1 should say so; `closes #2`.\n";
    let commit = repo.commit_all(message).unwrap();
    let written = git(dir.path(), &["log", "-1", "--format=%B", &commit]).unwrap();
    let joiner = crate::github::closing::JOINER;
    assert_eq!(
        written.trim_end(),
        format!(
            "Postil R1: follow-up of R0\n\nWhoever f{joiner}ixes #1 should say so; \
             `c{joiner}loses #2`."
        )
    );
}

#[test]
fn the_tree_lists_staged_deletions_and_rename_sources_as_it_lists_unstaged_ones() {
    let dir = TempDir::new("repo-staged-deletions");
    let root = dir.path();
    init_repo(root);

    for dir in ["web", "tests", "scripts"] {
        fs::create_dir(root.join(dir)).unwrap();
    }
    for file in [
        "web/types.ts",
        "tests/__init__.py",
        "scripts/seed.sh",
        "kept.txt",
        "uncached.txt",
    ] {
        fs::write(root.join(file), "text\n").unwrap();
    }
    git(root, &["add", "--all"]).unwrap();
    git(root, &["commit", "--quiet", "--message", "c"]).unwrap();

    let head = git(root, &["rev-parse", "HEAD"]).unwrap();
    let gitlink = format!("160000,{},vendor/sub", head.trim());
    git(root, &["update-index", "--add", "--cacheinfo", &gitlink]).unwrap();
    git(root, &["commit", "--quiet", "--message", "sub"]).unwrap();

    fs::remove_file(root.join("web/types.ts")).unwrap();
    git(root, &["rm", "--quiet", "tests/__init__.py"]).unwrap();
    git(root, &["mv", "scripts/seed.sh", "scripts/seed-renamed.sh"]).unwrap();
    // Out of the index but still on the disk: untracked, and listed once.
    git(root, &["rm", "--quiet", "--cached", "uncached.txt"]).unwrap();
    git(root, &["rm", "--quiet", "--cached", "vendor/sub"]).unwrap();

    let (files, statuses) = Repo::open(root).unwrap().files_and_statuses().unwrap();
    let files = with_staged_deletions(files, &statuses);
    assert_eq!(
        files,
        [
            "kept.txt",
            "scripts/seed-renamed.sh",
            "scripts/seed.sh",
            "tests/__init__.py",
            "uncached.txt",
            "web/types.ts",
        ],
        "{statuses:?}"
    );
    for deleted in ["scripts/seed.sh", "tests/__init__.py", "web/types.ts"] {
        assert_eq!(statuses[deleted], "D", "{deleted}");
    }
}

#[test]
fn staged_deletions_join_the_files_in_order_and_only_once() {
    let files = |paths: &[&str]| {
        paths
            .iter()
            .map(|&path| path.to_owned())
            .collect::<Vec<_>>()
    };

    let statuses: HashMap<String, String> = [("b", "D"), ("d", "D"), ("c", "M"), ("e", "?")]
        .into_iter()
        .map(|(path, code)| (path.to_owned(), code.to_owned()))
        .collect();
    assert_eq!(
        with_staged_deletions(files(&["a", "b", "c", "e"]), &statuses),
        ["a", "b", "c", "d", "e"]
    );

    // Every deleted path already listed: the list as it was.
    let listed = files(&["b", "c", "d", "e"]);
    assert_eq!(with_staged_deletions(listed.clone(), &statuses), listed);
}
