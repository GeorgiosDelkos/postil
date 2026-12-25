//! Projects: `/api/repo`, `/api/open`, `/api/init` and `/api/recent`, and the project
//! opened at start (`startup_repo`), which no request reaches.

use super::*;

#[test]
fn repo_lists_tracked_and_untracked_files_but_not_ignored_ones() {
    let repo = TempRepo::new("list");
    repo.write("src/tracked.rs", "fn a() {}\n");
    repo.git(&["add", "src/tracked.rs"]);
    repo.write("untracked.txt", "x\n");
    repo.write(".gitignore", "ignored.log\n");
    repo.write("ignored.log", "x\n");

    let info = get_json(&repo.site(), "postil://localhost/api/repo");

    assert_eq!(info["branch"], "trunk");
    assert_eq!(
        info["name"],
        repo.root.file_name().unwrap().to_str().unwrap()
    );
    assert_eq!(
        info["files"],
        serde_json::json!([".gitignore", "src/tracked.rs", "untracked.txt"])
    );
    assert_eq!(info["bench"], serde_json::Value::Null);
}

#[test]
fn repo_leaves_out_repositories_inside_it_untracked_or_submodules() {
    let repo = TempRepo::new("list-nested");
    repo.write("a.txt", "a\n");
    repo.git(&["init", "--quiet", "nested"]);
    repo.write("nested/n.txt", "n\n");

    // A submodule as the index records it: a gitlink, mode 160000, naming a commit of the
    // other repository (any id will do; nothing here reads it).
    fs::create_dir(repo.root.join("sub")).unwrap();

    let gitlink = format!("160000,{},sub", "1".repeat(40));
    repo.git(&["update-index", "--add", "--cacheinfo", &gitlink]);

    let info = get_json(&repo.site(), "postil://localhost/api/repo");

    assert_eq!(info["files"], serde_json::json!(["a.txt"]));
}

#[test]
fn repo_leaves_out_files_outside_a_sparse_checkout() {
    let repo = TempRepo::new("list-sparse");
    fs::create_dir(repo.root.join("away")).unwrap();
    repo.write("src/kept.rs", "fn kept() {}\n");
    repo.write("away/gone.rs", "fn gone() {}\n");
    repo.git(&["add", "."]);

    let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    repo.git(&[&identity[..], &["commit", "--quiet", "-m", "both"]].concat());

    // `away/gone.rs` stays in the index but leaves the disk.
    repo.git(&["sparse-checkout", "set", "src"]);

    let info = get_json(&repo.site(), "postil://localhost/api/repo");

    assert_eq!(info["files"], serde_json::json!(["src/kept.rs"]));
}

#[test]
fn repo_keeps_a_skip_worktree_file_that_is_on_disk() {
    // Not in a sparse checkout: there git ignores a skip-worktree bit set by hand.
    let repo = TempRepo::new("list-skip-worktree");
    repo.write("src/local.toml", "key = 1\n");
    repo.git(&["add", "."]);

    let identity = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    repo.git(&[&identity[..], &["commit", "--quiet", "-m", "one"]].concat());

    // Hidden from `git status`, as people do with a config file they edit locally.
    repo.git(&["update-index", "--skip-worktree", "src/local.toml"]);

    let info = get_json(&repo.site(), "postil://localhost/api/repo");

    assert_eq!(info["files"], serde_json::json!(["src/local.toml"]));
}

#[test]
fn a_repository_whose_path_holds_a_newline_opens() {
    let probe = std::env::temp_dir().join(format!("postil-{}-probe\n", std::process::id()));
    if let Err(error) = fs::create_dir(&probe) {
        eprintln!("skipped: this filesystem refuses a newline in a name ({error})");

        return;
    }

    fs::remove_dir(&probe).unwrap();

    let repo = TempRepo::new("line\nbreak");
    repo.write("src/a.rs", "fn a() {}\n");

    let info = get_json(&repo.site(), "postil://localhost/api/repo");

    assert_eq!(info["files"], serde_json::json!(["src/a.rs"]));

    let name = format!("postil-{}-line\nbreak", std::process::id());
    assert_eq!(info["name"], name);
}

#[test]
fn without_a_project_the_page_gets_null_and_project_routes_say_to_open_one() {
    let repo = TempRepo::new("no-project");
    let site = repo.empty_site();

    let (status, body) = get(&site, "postil://localhost/api/repo");
    assert_eq!((status, body.as_str()), (StatusCode::OK, "null"));
    for uri in ["/api/notes", "/api/file?path=a.rs"] {
        let (status, body) = get(&site, &format!("postil://localhost{uri}"));
        assert_eq!(status, StatusCode::CONFLICT, "{uri}");
        assert!(body.contains("open a folder first"), "{uri}: {body}");
    }
}

#[test]
fn opening_a_folder_makes_its_repository_the_project_and_lists_it_first() {
    let first = TempRepo::new("open-first");
    let second = TempRepo::new("open-second");
    second.write("src/b.rs", "fn b() {}\n");

    let site = first.empty_site();

    for repo in [&first, &second] {
        let (status, body) = post(
            &site,
            "postil://localhost/api/open",
            &open_request(&repo.root),
        );
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let info = get_json(&site, "postil://localhost/api/repo");
    assert_eq!(info["files"], serde_json::json!(["src/b.rs"]));
    assert_eq!(info["warning"], serde_json::Value::Null);

    let recent = get_json(&site, "postil://localhost/api/recent");
    let paths: Vec<&str> = recent
        .as_array()
        .unwrap()
        .iter()
        .map(|project| project["path"].as_str().unwrap())
        .collect();

    let root = |repo: &TempRepo| site_root(&repo.root);
    assert_eq!(paths, [root(&second), root(&first)]);
    assert_eq!(recent[0]["exists"], true);
    assert_eq!(
        recent[0]["name"],
        second.root.file_name().unwrap().to_str().unwrap()
    );
}

#[test]
fn a_plain_folder_is_refused_with_its_own_status_until_it_is_made_a_repository() {
    let repo = TempRepo::new("init-recent");
    let site = repo.empty_site();
    let folder = plain_folder("init");

    let (status, body) = post(&site, "postil://localhost/api/open", &open_request(&folder));
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("is not in a git repository"), "{body}");
    assert_eq!(get(&site, "postil://localhost/api/repo").1, "null");

    let (status, body) = post(&site, "postil://localhost/api/init", &open_request(&folder));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(folder.join(".git").is_dir());

    let info = get_json(&site, "postil://localhost/api/repo");
    assert_eq!(info["root"], site_root(&folder));
    drop(fs::remove_dir_all(&folder));
}

#[test]
fn bad_open_requests_name_the_problem() {
    let repo = TempRepo::new("open-bad");
    let site = repo.empty_site();

    let missing = open_request(Path::new("/no/such/folder"));
    let (status, body) = post(&site, "postil://localhost/api/open", &missing);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, "/no/such/folder is not a folder");

    let (status, body) = post(&site, "postil://localhost/api/open", "{\"dir\": \"x\"}");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("unreadable request"), "{body}");

    for route in ["open", "init"] {
        let (status, _) = get(&site, &format!("postil://localhost/api/{route}"));
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{route}");
    }
}

#[test]
fn a_folder_with_a_broken_git_link_gets_git_s_error_and_no_offer_to_init() {
    let repo = TempRepo::new("broken-gitlink");
    let site = repo.empty_site();
    let folder = plain_folder("broken-gitlink");
    // What a linked worktree looks like after its git directory was removed.
    fs::write(folder.join(".git"), "gitdir: /no/such/git/dir\n").unwrap();

    let (status, body) = post(&site, "postil://localhost/api/open", &open_request(&folder));
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(body.starts_with("git rev-parse"), "{body}");

    let (status, _) = post(&site, "postil://localhost/api/init", &open_request(&folder));
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(folder.join(".git").is_file(), "the link is left as it was");
    drop(fs::remove_dir_all(&folder));
}

#[test]
fn a_recent_list_that_cannot_be_written_warns_and_the_project_still_opens() {
    let repo = TempRepo::new("recent-unwritable");
    // The list's path is a directory, so no file can be renamed onto it.
    fs::create_dir_all(repo.config().join("recent.json/inside")).unwrap();

    let site = repo.empty_site();

    let (status, body) = post(
        &site,
        "postil://localhost/api/open",
        &open_request(&repo.root),
    );
    assert_eq!(status, StatusCode::OK, "{body}");

    // Every load of the project shows it: a request from the page being replaced must
    // not be the one that takes it.
    for _ in 0..2 {
        let info = get_json(&site, "postil://localhost/api/repo");
        let warning = info["warning"].as_str().unwrap();
        assert!(
            warning.contains("cannot update the recent projects"),
            "{warning}"
        );
    }
}

#[test]
fn without_a_configuration_directory_the_recent_list_is_off_and_projects_open() {
    let repo = TempRepo::new("recent-off");
    let site = Site::new(None, None, None, no_agents(), quiet());

    site.open(Repo::open(&repo.root).unwrap(), LiveRun::Stop)
        .unwrap();
    let info = get_json(&site, "postil://localhost/api/repo");
    assert_eq!(
        info["warning"],
        "recent projects are off: cannot find the home directory (is HOME set?)"
    );
    assert_eq!(get(&site, "postil://localhost/api/recent").1, "[]");
}

#[test]
fn a_benchmark_leaves_the_recent_list_alone() {
    let repo = TempRepo::new("recent-bench");
    repo.write("a.rs", "fn a() {}\n");
    let recent = repo.config().join("recent.json");
    let site = Site::new(
        Some(&repo.config()),
        None,
        Some("a.rs"),
        no_agents(),
        quiet(),
    );

    site.open(Repo::open(&repo.root).unwrap(), LiveRun::Stop)
        .unwrap();
    assert!(!recent.exists());
    assert_eq!(
        get_json(&site, "postil://localhost/api/repo")["warning"],
        serde_json::Value::Null
    );
}

#[test]
fn init_inside_a_repository_opens_it_and_makes_no_repository_within() {
    let repo = TempRepo::new("init-inside");
    repo.write("src/a.rs", "fn a() {}\n");
    let site = repo.empty_site();

    let src = repo.root.join("src");
    let (status, body) = post(&site, "postil://localhost/api/init", &open_request(&src));
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!src.join(".git").exists(), "no nested repository");

    let info = get_json(&site, "postil://localhost/api/repo");
    assert_eq!(info["root"], site_root(&repo.root));
}

pub(super) fn percent_encode_query(text: &str) -> String {
    use std::fmt::Write;

    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else {
            write!(out, "%{byte:02X}").unwrap();
        }
    }

    out
}

#[test]
fn a_recent_project_that_was_moved_is_listed_as_missing() {
    let repo = TempRepo::new("recent-moved");
    let site = repo.empty_site();
    let folder = plain_folder("moved+a & b");
    let (status, body) = post(&site, "postil://localhost/api/init", &open_request(&folder));
    assert_eq!(status, StatusCode::OK, "{body}");
    fs::remove_dir_all(&folder).unwrap();

    let recent = get_json(&site, "postil://localhost/api/recent");
    assert_eq!(recent[0]["exists"], false);

    let gone = recent[0]["path"].as_str().unwrap();
    let uri = format!(
        "postil://localhost/api/recent?path={}",
        percent_encode_query(gone)
    );

    // Bench mode leaves the user's real recent.json untouched.
    let bench_site = Site::new(
        Some(&repo.config()),
        None,
        Some("src/a.rs"),
        no_agents(),
        quiet(),
    );
    let (status, _) = delete(&bench_site, &uri);
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        get_json(&site, "postil://localhost/api/recent")
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let (status, body) = delete(&site, &uri);
    assert_eq!(status, StatusCode::OK, "{body}");
    let after: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(after, serde_json::json!([]));
    assert_eq!(
        get_json(&site, "postil://localhost/api/recent"),
        serde_json::json!([])
    );

    let (status, _) = delete(&site, "postil://localhost/api/recent");
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = delete(&site, "postil://localhost/api/recent?path=");
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[test]
fn removing_a_recent_project_also_removes_it_from_the_hub() {
    let first = TempRepo::new("recent-hub-first");
    let second = TempRepo::new("recent-hub-second");
    let site = first.empty_site();

    let (status, body) = post(
        &site,
        "postil://localhost/api/open",
        &open_request(&first.root),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = post(
        &site,
        "postil://localhost/api/open",
        &open_request(&second.root),
    );
    assert_eq!(status, StatusCode::OK, "{body}");

    for path in [&first.root, &second.root] {
        let add_body = serde_json::json!({ "action": "add", "path": path }).to_string();
        let (status, body) = post(&site, "postil://localhost/api/hub/repos", &add_body);
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    let repo_paths = |site: &Site| -> Vec<String> {
        let hub = get_json(site, "postil://localhost/api/hub");
        hub["repos"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["path"].as_str().unwrap().to_owned())
            .collect()
    };
    let first_path = first
        .root
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let second_path = second
        .root
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let hub_before = repo_paths(&site);
    assert!(
        hub_before.contains(&first_path),
        "first in hub: {hub_before:?}"
    );
    assert!(
        hub_before.contains(&second_path),
        "second in hub: {hub_before:?}"
    );

    // Bench mode leaves both recent.json and the Hub untouched.
    let uri = format!(
        "postil://localhost/api/recent?path={}",
        percent_encode_query(&first_path)
    );
    let bench_site = Site::new(
        Some(&first.config()),
        None,
        Some("src/a.rs"),
        no_agents(),
        quiet(),
    );
    let (status, _) = delete(&bench_site, &uri);
    assert_eq!(status, StatusCode::OK);
    assert!(repo_paths(&site).contains(&first_path));

    // Removing the first project from recent clears it from the Hub too, leaving the second.
    let (status, body) = delete(&site, &uri);
    assert_eq!(status, StatusCode::OK, "{body}");
    let hub_after = repo_paths(&site);
    assert!(
        !hub_after.contains(&first_path),
        "first removed from hub: {hub_after:?}"
    );
    assert!(
        hub_after.contains(&second_path),
        "second still in hub: {hub_after:?}"
    );

    let recent_after: Vec<String> = get_json(&site, "postil://localhost/api/recent")
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(recent_after, vec![second_path.clone()]);

    // Removing a project whose folder is already gone on disk still clears it from the Hub.
    fs::remove_dir_all(&second.root).unwrap();
    let missing_uri = format!(
        "postil://localhost/api/recent?path={}",
        percent_encode_query(&second_path)
    );
    let (status, body) = delete(&site, &missing_uri);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !repo_paths(&site).contains(&second_path),
        "missing repo removed from hub"
    );
    assert_eq!(
        get_json(&site, "postil://localhost/api/recent"),
        serde_json::json!([])
    );
}

fn write_hub_issue_cache(repo: &TempRepo, repo_path: &str, name: &str, number: u64, title: &str) {
    let dir = repo.root.join(".git/postil");
    fs::create_dir_all(&dir).unwrap();
    let cache = serde_json::json!({
        "version": 5,
        "syncedAt": 2_000_000_000u64,
        "listCut": {},
        "items": [{
            "kind": "issue",
            "repoPath": repo_path,
            "repoName": name,
            "number": number,
            "title": title,
            "url": format!("https://github.com/o/{name}/issues/{number}"),
            "body": "",
            "labels": [],
            "assignees": [],
            "author": "alice",
            "createdAt": "2026-12-01T00:00:00Z",
            "updatedAt": "2026-12-01T00:00:00Z",
            "priority": "P2",
            "priorityScore": 1,
            "priorityReason": "",
            "recommendedLane": "easy",
            "laneReason": "",
            "revision": "1",
        }],
    });
    fs::write(
        dir.join("hub-cache.json"),
        serde_json::to_vec_pretty(&cache).unwrap(),
    )
    .unwrap();
}

fn hub_repos_and_titles(site: &Site) -> (Vec<String>, Vec<String>) {
    let hub = get_json(site, "postil://localhost/api/hub");
    let repos = hub["repos"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["path"].as_str().unwrap().to_owned())
        .collect();
    let titles = hub["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap().to_owned())
        .collect();

    (repos, titles)
}

#[test]
fn removing_a_recent_project_after_reopening_clears_its_hub_repo_and_issues() {
    let first = TempRepo::new("reopen-remove-first");
    let second = TempRepo::new("reopen-remove-second");
    first.git(&["remote", "add", "origin", "https://github.com/o/first.git"]);
    second.git(&["remote", "add", "origin", "https://github.com/o/second.git"]);

    let config = first.config();
    let first_path = site_root(&first.root);
    let second_path = site_root(&second.root);
    write_hub_issue_cache(&first, &first_path, "first", 10, "First repo issue");
    write_hub_issue_cache(&second, &second_path, "second", 20, "Second repo issue");

    // Session 1: open both projects from the welcome screen so both are in recent.json and
    // hub.json.
    {
        let site = Site::new(Some(&config), None, None, no_agents(), quiet());
        let (status, body) = post(
            &site,
            "postil://localhost/api/open",
            &open_request(&first.root),
        );
        assert_eq!(status, StatusCode::OK, "{body}");
        let (status, body) = post(
            &site,
            "postil://localhost/api/open",
            &open_request(&second.root),
        );
        assert_eq!(status, StatusCode::OK, "{body}");
    }

    // Also verify symlink / non-canonical path stored in hub.json is still removed cleanly.
    let link_dir = crate::testing::TempDir::new("reopen-remove-link");
    let first_alias = link_dir.path().join("first-alias");
    std::os::unix::fs::symlink(&first.root, &first_alias).unwrap();
    let hub_file = config.join("hub.json");
    let hub_raw = fs::read_to_string(&hub_file).unwrap();
    let first_alias_str = first_alias.to_str().unwrap();
    assert!(
        hub_raw.contains(&first_path),
        "first path saved in hub.json: {hub_raw}"
    );
    fs::write(&hub_file, hub_raw.replace(&first_path, first_alias_str)).unwrap();

    // Session 2: reopen the application (fresh Site on the same config dir), remove the first
    // project from the welcome screen, then open the second project.
    {
        let reopened = Site::new(Some(&config), None, None, no_agents(), quiet());
        let (before_repos, before_titles) = hub_repos_and_titles(&reopened);
        assert!(
            before_repos.iter().any(|r| r == first_alias_str),
            "symlink alias loaded from hub.json: {before_repos:?}"
        );
        assert!(
            before_titles.iter().any(|t| t == "First repo issue"),
            "first issue loaded on reopen: {before_titles:?}"
        );
        assert!(
            before_titles.iter().any(|t| t == "Second repo issue"),
            "second issue loaded on reopen: {before_titles:?}"
        );

        let uri = format!(
            "postil://localhost/api/recent?path={}",
            percent_encode_query(&first_path)
        );
        let (status, body) = delete(&reopened, &uri);
        assert_eq!(status, StatusCode::OK, "{body}");

        let (status, body) = post(
            &reopened,
            "postil://localhost/api/open",
            &open_request(&second.root),
        );
        assert_eq!(status, StatusCode::OK, "{body}");

        let (after_repos, after_titles) = hub_repos_and_titles(&reopened);
        assert_eq!(after_repos, vec![second_path.clone()]);
        assert_eq!(after_titles, vec!["Second repo issue".to_owned()]);
    }

    // Session 3: reopening again keeps the removed project and its issues off the timeline.
    let third = Site::new(Some(&config), None, None, no_agents(), quiet());
    let (persisted_repos, persisted_titles) = hub_repos_and_titles(&third);
    assert_eq!(persisted_repos, vec![second_path]);
    assert_eq!(persisted_titles, vec!["Second repo issue".to_owned()]);
}

#[test]
fn repo_is_found_from_a_subdirectory() {
    let repo = TempRepo::new("subdir");
    repo.write("src/a.rs", "fn a() {}\n");

    let site = Site::new(
        Some(&repo.config()),
        None,
        Some("src/a.rs"),
        no_agents(),
        quiet(),
    );
    site.open(Repo::open(&repo.root.join("src")).unwrap(), LiveRun::Stop)
        .unwrap();
    let info = get_json(&site, "postil://localhost/api/repo");

    assert_eq!(info["files"], serde_json::json!(["src/a.rs"]));
    assert_eq!(info["bench"], "src/a.rs");
}

#[test]
fn the_last_project_reopens_only_when_the_settings_ask_and_it_still_opens() {
    let repo = TempRepo::new("settings-reopen");
    let other = TempRepo::new("settings-reopen-other");
    let recent = repo.config().join("recent.json");
    recent::record(&recent, Path::new(&site_root(&other.root))).unwrap();

    let raw: RawSettings =
        serde_json::from_value(serde_json::json!({ "reopenLastProject": true })).unwrap();
    let reopen = Settings::try_from(raw).unwrap();
    let root = |found: Option<Repo>| found.map(|repo| repo.root().to_owned());

    let opened = startup_repo(None, &reopen, Some(&recent)).unwrap();
    assert_eq!(root(opened), Some(PathBuf::from(site_root(&other.root))));

    let off = startup_repo(None, &Settings::default(), Some(&recent)).unwrap();
    assert_eq!(root(off), None, "off by default");

    let given = startup_repo(Some(&repo.root), &reopen, Some(&recent)).unwrap();
    assert_eq!(
        root(given),
        Some(PathBuf::from(site_root(&repo.root))),
        "a folder on the command line wins"
    );
    assert_eq!(root(startup_repo(None, &reopen, None).unwrap()), None);

    let other_root = other.root.clone();
    drop(other);
    assert!(!other_root.exists());

    let gone = startup_repo(None, &reopen, Some(&recent)).unwrap();
    assert_eq!(
        root(gone),
        None,
        "a project that is gone shows the welcome screen"
    );
}

/// Opening a project the Hub does not list lists it, selected, in `hub.json`, so the page,
/// reloading into it, shows its issues: from the page, or named on the command line. One the
/// engineer removed stays off the Hub at the next start, until they open it again; one the Hub
/// cannot sync, or one a benchmark opens, is not listed.
#[test]
fn opening_a_project_lists_it_on_the_hub_until_it_is_removed() {
    let github = TempRepo::new("hub-open-github");
    github.git(&["remote", "add", "origin", "https://github.com/o/r.git"]);

    let local = TempRepo::new("hub-open-local");
    let site = github.empty_site();
    let key = site_root(&github.root);
    let saved = || fs::read_to_string(github.config().join("hub.json")).unwrap_or_default();
    let listed = |site: &Site| site.hub.is_monitored(&key);
    let raw: RawSettings =
        serde_json::from_value(serde_json::json!({ "reopenLastProject": true })).unwrap();
    let reopen = Settings::try_from(raw).unwrap();

    let (status, body) = post(
        &site,
        "postil://localhost/api/open",
        &open_request(&local.root),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        !site.hub.is_monitored(&site_root(&local.root)),
        "no GitHub remote"
    );

    let (status, body) = post(
        &site,
        "postil://localhost/api/open",
        &open_request(&github.root),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(listed(&site));

    let hub = get_json(&site, "postil://localhost/api/hub");
    assert!(hub.to_string().contains(&key), "{hub}");
    assert!(saved().contains(&key), "{}", saved());

    let remove = serde_json::json!({ "action": "remove", "path": key }).to_string();
    let (status, body) = post(&site, "postil://localhost/api/hub/repos", &remove);
    assert_eq!(status, StatusCode::OK, "{body}");
    open_at_start(&site, None, &reopen).unwrap();
    assert!(!listed(&site), "removed, and not opened again");
    open_at_start(&site, Some(&github.root), &reopen).unwrap();
    assert!(listed(&site), "named on the command line");

    let bench = Site::new(
        Some(&local.config()),
        None,
        Some("a.rs"),
        no_agents(),
        quiet(),
    );
    let (status, body) = post(
        &bench,
        "postil://localhost/api/open",
        &open_request(&github.root),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!listed(&bench), "a benchmark changes no list");
}

/// A full pool of real projects gives up one with nothing under way, and none that has a
/// pipeline waiting at its Plan Gate: closed, the gate could not be answered here, and would
/// no longer own its item in this process.
#[test]
fn a_full_background_pool_closes_an_idle_project_but_keeps_one_with_a_gate_waiting() {
    use crate::site::projects::{BACKGROUND_POOL, evict_idle_when_full};

    let open = TempRepo::new("pool-open");
    open.write("a.txt", "a\n");
    let (site, _nudges) = run_site(&open, "pipeline");
    let settings = site.current_settings();
    let repos: Vec<TempRepo> = (0..BACKGROUND_POOL)
        .map(|n| {
            let repo = TempRepo::new(&format!("pool-{n}"));
            repo.write("a.txt", "a\n");
            repo.commit();

            repo
        })
        .collect();
    let runners: Vec<_> = repos
        .iter()
        .map(|repo| site.runner_for_repo(&repo.root).unwrap())
        .collect();

    let pool = || lock(&site.background_projects);
    // Idle, every one: one goes.
    assert_eq!(pool().len(), BACKGROUND_POOL);

    let evicted = evict_idle_when_full(&mut pool()).expect("an idle project goes");
    evicted.runner.close();
    let gone = evicted.repo.root().to_path_buf();
    let kept: Vec<_> = repos
        .iter()
        .zip(&runners)
        .filter(|(repo, _)| fs::canonicalize(&repo.root).unwrap() != gone)
        .collect();

    let again = TempRepo::new("pool-again");
    again.write("a.txt", "a\n");
    again.commit();
    site.runner_for_repo(&again.root).unwrap();
    assert_eq!(pool().len(), BACKGROUND_POOL);

    // Each with a gate waiting, and no run: none goes.
    let mut runners: Vec<_> = kept.iter().map(|(_, runner)| Arc::clone(runner)).collect();
    runners.push(site.runner_for_repo(&again.root).unwrap());
    for (n, runner) in runners.iter().enumerate() {
        let request = serde_json::from_value(serde_json::json!({
            "lane": "hard",
            "kind": "issue",
            "number": n + 1,
            "title": "Split the slot lock",
            "body": "Runs wait on each other.",
            "humanGate": true,
        }))
        .unwrap();
        runner.start_pipeline(request, &settings).unwrap();
    }

    let deadline = Instant::now() + WAIT;
    while runners
        .iter()
        .any(|runner| runner.busy() || !runner.has_active_pipeline())
    {
        assert!(
            Instant::now() < deadline,
            "the plans never reached their gates"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    assert!(evict_idle_when_full(&mut pool()).is_none());
    assert_eq!(pool().len(), BACKGROUND_POOL);
    site.shutdown();
}

/// A pipeline waiting at its Plan Gate is no run, so switching projects does not ask about it;
/// its project is kept in the background, the gate with it, rather than closed.
#[test]
fn switching_away_from_a_project_with_a_gate_waiting_keeps_it_in_the_background() {
    let open = TempRepo::new("switch-gate");
    open.write("a.txt", "a\n");
    let (site, _nudges) = run_site(&open, "pipeline");
    let settings = site.current_settings();
    let runner = site.runner().unwrap();
    let request = serde_json::from_value(serde_json::json!({
        "lane": "hard",
        "kind": "issue",
        "number": 1,
        "title": "Split the slot lock",
        "body": "Runs wait on each other.",
        "humanGate": true,
    }))
    .unwrap();
    runner.start_pipeline(request, &settings).unwrap();

    let deadline = Instant::now() + WAIT;
    while runner.busy() || !runner.has_active_pipeline() {
        assert!(Instant::now() < deadline, "the plan never reached its gate");
        std::thread::sleep(Duration::from_millis(20));
    }

    // What the window read of the project is cached for it: a file, and the notes.
    get_json(&site, "postil://localhost/api/file?path=a.txt");
    get_json(&site, "postil://localhost/api/notes");

    let caches = site
        .open_project(|project| {
            (
                Arc::clone(&project.file_cache),
                Arc::clone(&project.notes_cache),
            )
        })
        .unwrap();
    let cached = || {
        let files = lock(&caches.0);
        let notes = lock(&caches.1);
        (files.entries.len(), files.total_bytes > 0, notes.is_some())
    };
    assert_eq!(cached(), (1, true, true));

    let other = TempRepo::new("switch-gate-other");
    other.write("a.txt", "a\n");
    other.commit();
    site.open(Repo::open(&other.root).unwrap(), LiveRun::Refuse)
        .unwrap();
    let kept = lock(&site.background_projects)
        .get(&fs::canonicalize(&open.root).unwrap())
        .map(|project| Arc::clone(&project.runner));
    let kept = kept.expect("the project with a gate waiting is kept");
    assert!(kept.has_active_pipeline());

    // No window shows the project now, so it holds no reply for one: up to 32 MB a project
    // of highlighted files would otherwise stay for as long as it is kept.
    assert_eq!(cached(), (0, false, false));
    site.shutdown();
}

/// The background pool closes an idle project only once it is full, and never a busy one:
/// with every project busy, it grows past its size rather than kill a live run. Of the idle
/// ones, the one used longest ago goes.
#[test]
fn a_full_background_pool_gives_up_an_idle_project_and_never_a_busy_one() {
    use crate::site::projects::{BACKGROUND_POOL, evict_when_full};
    use std::collections::HashMap;

    // Each entry is when that project was used, and whether it is busy.
    let pool_of = |entries: &[(u64, bool)]| -> HashMap<PathBuf, (u64, bool)> {
        entries
            .iter()
            .enumerate()
            .map(|(index, &entry)| (PathBuf::from(format!("/repo/{index}")), entry))
            .collect()
    };

    let used = |entry: &(u64, bool)| entry.0;
    let idle = |entry: &(u64, bool)| !entry.1;

    // Room left: nothing is taken out, idle or not.
    let mut room = pool_of(&[(0, false); BACKGROUND_POOL - 1]);
    assert_eq!(evict_when_full(&mut room, used, idle), None);
    assert_eq!(room.len(), BACKGROUND_POOL - 1);

    // Full: the one idle project goes, the busy ones stay.
    let mut busy = vec![(0, true); BACKGROUND_POOL];
    busy[3] = (0, false);
    let mut full = pool_of(&busy);
    assert_eq!(evict_when_full(&mut full, used, idle), Some((0, false)));
    assert!(!full.contains_key(Path::new("/repo/3")));
    assert!(full.values().all(|&(_, busy)| busy));

    // Full of idle projects used in turn: the one used longest ago goes, whatever order the
    // map holds them in, and a busy one used before it is passed over.
    let mut entries: Vec<(u64, bool)> = (0..BACKGROUND_POOL as u64)
        .map(|n| (BACKGROUND_POOL as u64 - n + 10, false))
        .collect();
    entries[1] = (5, false);
    entries[6] = (1, true);
    let mut idle_pool = pool_of(&entries);
    assert_eq!(
        evict_when_full(&mut idle_pool, used, idle),
        Some((5, false))
    );
    assert!(!idle_pool.contains_key(Path::new("/repo/1")));

    // Full of busy projects, or past full: none goes.
    let mut all_busy = pool_of(&[(0, true); BACKGROUND_POOL + 1]);
    assert_eq!(evict_when_full(&mut all_busy, used, idle), None);
    assert_eq!(all_busy.len(), BACKGROUND_POOL + 1);
}

/// Autopilot's projects in a full pool: the one it asked for longest ago is closed to make
/// room, not one it has just used.
#[test]
fn a_full_background_pool_closes_the_project_used_longest_ago() {
    use crate::site::projects::BACKGROUND_POOL;

    let open = TempRepo::new("lru-open");
    open.write("a.txt", "a\n");
    let (site, _nudges) = run_site(&open, "plain");
    let repos: Vec<TempRepo> = (0..=BACKGROUND_POOL)
        .map(|n| {
            let repo = TempRepo::new(&format!("lru-{n}"));
            repo.write("a.txt", "a\n");
            repo.commit();

            repo
        })
        .collect();
    for repo in &repos[..BACKGROUND_POOL] {
        site.runner_for_repo(&repo.root).unwrap();
    }

    // Every project but the second is used again, the first last of all.
    for repo in repos[2..BACKGROUND_POOL].iter().chain(&repos[..1]) {
        site.runner_for_repo(&repo.root).unwrap();
    }

    site.runner_for_repo(&repos[BACKGROUND_POOL].root).unwrap();
    let pool = lock(&site.background_projects);
    assert_eq!(pool.len(), BACKGROUND_POOL);

    let held = |repo: &TempRepo| pool.contains_key(&fs::canonicalize(&repo.root).unwrap());
    assert!(!held(&repos[1]), "the project used longest ago is closed");
    assert_eq!(
        repos.iter().filter(|repo| held(repo)).count(),
        BACKGROUND_POOL
    );
    drop(pool);
    site.shutdown();
}

#[test]
fn opening_a_project_after_shutdown_returns_closing_without_panicking() {
    let open = TempRepo::new("open-after-shutdown-a");
    open.write("a.txt", "a\n");
    let (site, _nudges) = run_site(&open, "plain");
    let bg = TempRepo::new("open-after-shutdown-b");
    bg.write("b.txt", "b\n");
    bg.commit();

    // Place `bg` in the background pool, then shut down (which drains the pool).
    site.runner_for_repo(&bg.root).unwrap();
    site.shutdown();

    let err = site
        .open(Repo::open(&bg.root).unwrap(), LiveRun::Refuse)
        .unwrap_err();
    assert!(matches!(err, crate::Error::Closing(_)), "{err:?}");
    assert!(
        site.project
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none(),
        "shutdown site must not install an orphaned project"
    );
}

#[test]
fn opening_a_project_whose_pipelines_file_is_held_does_not_hold_up_requests() {
    let open = TempRepo::new("open-unheld-a");
    let next = TempRepo::new("open-unheld-b");
    let site = open.site();

    // Another window holds the next project's pipelines file, as it does while it saves: the
    // runner made for the project waits for it.
    let next_repo = Repo::open(&next.root).unwrap();
    let pipelines = next_repo.pipelines_file();
    fs::create_dir_all(pipelines.parent().unwrap()).unwrap();
    fs::write(&pipelines, "{}").unwrap();

    let held = crate::files::lock(&pipelines.with_extension("lock")).unwrap();
    std::thread::scope(|scope| {
        let opening = scope.spawn(|| site.open(next_repo, LiveRun::Stop));

        // Long enough for the open to reach the held lock. Should it not have, the read below
        // passes for another reason, and never fails for one.
        std::thread::sleep(Duration::from_millis(300));

        let asked = Instant::now();
        site.repo().unwrap();
        let waited = asked.elapsed();
        drop(held);
        opening.join().unwrap().unwrap();
        assert!(
            waited < crate::files::LOCK_WAIT / 2,
            "a request waited {waited:?} for the open project while another was being made"
        );
    });
    assert_eq!(
        site.repo().unwrap().root(),
        Repo::open(&next.root).unwrap().root()
    );
}

/// The paths of the projects `site` lists, and of the repositories its Hub follows.
fn projects_and_followed(site: &Site) -> (Vec<String>, Vec<String>) {
    let recent = get_json(site, "postil://localhost/api/recent");
    let projects = recent
        .as_array()
        .unwrap()
        .iter()
        .map(|project| project["path"].as_str().unwrap().to_owned())
        .collect();

    (projects, site.hub.listed_paths())
}

#[test]
fn a_repository_added_or_removed_on_the_hub_is_one_among_the_projects_too() {
    let opened = TempRepo::new("link-opened");
    let added = TempRepo::new("link-added");
    let site = opened.empty_site();
    let (opened_path, added_path) = (site_root(&opened.root), site_root(&added.root));
    let change = |action: &str| {
        let body = serde_json::json!({ "action": action, "path": added.root }).to_string();
        let (status, body) = post(&site, "postil://localhost/api/hub/repos", &body);
        assert_eq!(status, StatusCode::OK, "{body}");
    };

    let (status, body) = post(
        &site,
        "postil://localhost/api/open",
        &open_request(&opened.root),
    );
    assert_eq!(status, StatusCode::OK, "{body}");

    change("add");
    let (projects, followed) = projects_and_followed(&site);
    assert_eq!(projects, [opened_path.clone(), added_path.clone()]);
    assert_eq!(followed, [added_path]);

    change("remove");
    let (projects, followed) = projects_and_followed(&site);
    assert_eq!(projects, [opened_path]);
    assert!(followed.is_empty(), "{followed:?}");
}

/// Lists an older Postil left apart are linked at start, the projects winning; with the list of
/// projects damaged, it is made again from the Hub, which loses nothing.
#[test]
fn a_start_makes_the_hub_follow_the_projects_and_a_damaged_list_does_not_empty_it() {
    let project = TempRepo::new("link-project");
    project.git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/o/project.git",
    ]);

    let stray = TempRepo::new("link-stray");
    let recent = project.config().join("recent.json");
    let project_path = site_root(&project.root);
    recent::record(&recent, Path::new(&project_path)).unwrap();
    project
        .empty_site()
        .hub
        .add_repo(&stray.root, false)
        .unwrap();

    let start = || {
        let site = project.empty_site();
        open_at_start(&site, None, &Settings::default()).unwrap();

        projects_and_followed(&site)
    };
    let linked = (vec![project_path.clone()], vec![project_path]);
    assert_eq!(start(), linked);

    fs::write(&recent, "{ not json").unwrap();
    assert_eq!(start(), linked, "made again from the Hub");
}

/// A followed repository missing from a list an older Postil may have cut is made a project; from
/// a shorter list it is missing because the engineer never made it one.
#[test]
fn a_start_keeps_what_an_older_postil_may_have_cut_from_the_projects() {
    let followed = TempRepo::new("link-cut");
    let path = site_root(&followed.root);
    let recent = followed.config().join("recent.json");
    let start_with = |count: usize| {
        drop(fs::remove_file(&recent));
        for index in 0..count {
            recent::record(&recent, Path::new(&format!("/no/such/{index}"))).unwrap();
        }

        let site = followed.empty_site();
        site.hub.add_repo(&followed.root, false).unwrap();
        open_at_start(&site, None, &Settings::default()).unwrap();

        projects_and_followed(&site)
    };

    let (projects, hub) = start_with(10);
    assert_eq!(projects.last(), Some(&path));
    assert_eq!(hub, [path]);

    let (projects, hub) = start_with(9);
    assert_eq!(projects.len(), 9);
    assert!(hub.is_empty(), "{hub:?}");
}

#[test]
fn a_list_damaged_while_postil_runs_is_made_again_before_a_project_is_written_to_it() {
    let opened = TempRepo::new("link-damaged-opened");
    let added = TempRepo::new("link-damaged-added");
    let followed = TempRepo::new("link-damaged-followed");
    let recent = opened.config().join("recent.json");
    let site = opened.empty_site();
    site.hub.add_repo(&followed.root, false).unwrap();
    let [opened_path, added_path, followed_path] =
        [&opened, &added, &followed].map(|repo| site_root(&repo.root));

    fs::create_dir_all(opened.config()).unwrap();
    fs::write(&recent, "{ not json").unwrap();
    let (status, body) = post(
        &site,
        "postil://localhost/api/open",
        &open_request(&opened.root),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(recent::list(&recent), [opened_path, followed_path.clone()]);

    fs::write(&recent, "{ not json").unwrap();
    let add = serde_json::json!({ "action": "add", "path": added.root }).to_string();
    let (status, body) = post(&site, "postil://localhost/api/hub/repos", &add);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(recent::list(&recent), [followed_path, added_path]);
}

/// The Hub lists one working tree of a clone. A listed clone whose worktree is a project becomes
/// one too; once it is removed, the worktree, still a project, is followed at once.
#[test]
fn a_clone_and_its_worktree_stay_linked_at_start_and_when_one_is_removed() {
    let clone = TempRepo::new("link-clone");
    clone.write("a.txt", "a\n");
    clone.git(&["add", "-A"]);
    clone.git(&["commit", "-qm", "first"]);
    clone.git(&["remote", "add", "origin", "https://github.com/o/clone.git"]);

    let dir = crate::testing::TempDir::new("link-worktree");
    let linked = dir.path().join("side");
    clone.git(&["worktree", "add", "-b", "side", linked.to_str().unwrap()]);

    let clone_path = site_root(&clone.root);
    let linked_path = site_root(&linked);
    let recent = clone.config().join("recent.json");
    recent::record(&recent, Path::new(&linked_path)).unwrap();
    let site = clone.empty_site();
    site.hub.add_repo(&clone.root, false).unwrap();

    open_at_start(&site, None, &Settings::default()).unwrap();
    let (projects, hub) = projects_and_followed(&site);
    assert_eq!(projects, [linked_path.clone(), clone_path.clone()]);
    assert_eq!(hub, std::slice::from_ref(&clone_path));

    let remove = serde_json::json!({ "action": "remove", "path": clone_path }).to_string();
    let (status, body) = post(&site, "postil://localhost/api/hub/repos", &remove);
    assert_eq!(status, StatusCode::OK, "{body}");
    let (projects, hub) = projects_and_followed(&site);
    assert_eq!(projects, std::slice::from_ref(&linked_path));
    assert_eq!(hub, [linked_path]);
}

#[test]
fn a_repository_added_to_a_benchmark_s_hub_is_no_project() {
    let repo = TempRepo::new("link-bench");
    let bench = Site::new(
        Some(&repo.config()),
        None,
        Some("a.rs"),
        no_agents(),
        quiet(),
    );
    let add = serde_json::json!({ "action": "add", "path": repo.root }).to_string();
    let (status, body) = post(&bench, "postil://localhost/api/hub/repos", &add);
    assert_eq!(status, StatusCode::OK, "{body}");

    assert!(!repo.config().join("recent.json").exists());
}
