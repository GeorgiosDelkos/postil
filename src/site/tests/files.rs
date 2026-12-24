//! Files: `/api/file`, the page's own files, query strings, and `/api/folders`.

use super::*;

#[test]
fn file_comes_back_as_lines_of_tokens() {
    let repo = TempRepo::new("file");
    repo.write("src/my file.rs", "// hi\nfn a() {}\n");

    let view = get_json(
        &repo.site(),
        "postil://localhost/api/file?path=src%2Fmy%20file.rs",
    );

    assert_eq!(view["path"], "src/my file.rs");
    assert_eq!(view["lines"].as_array().unwrap().len(), 2);
    assert_eq!(view["lines"][0], serde_json::json!([["m", "// hi"]]));
    assert_eq!(view["lines"][1][0], serde_json::json!(["k", "fn"]));
}

/// A file saved by renaming a new one over it, with the same length and, as a volume with
/// times in whole seconds leaves it, the same time: shown as it is now, not from the cache.
#[test]
fn a_file_replaced_with_the_same_length_and_time_is_read_again() {
    let repo = TempRepo::new("file-same-stamp");
    repo.write("a.rs", "fn a() {}\n");
    let site = repo.site();
    let url = "postil://localhost/api/file?path=a.rs";
    let text = |site: &Site| get_json(site, url)["lines"][0].to_string();
    assert!(text(&site).contains("\"a\""), "{}", text(&site));

    let path = repo.root.join("a.rs");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let new = repo.root.join("a.rs.new");
    fs::write(&new, "fn b() {}\n").unwrap();
    fs::File::options()
        .write(true)
        .open(&new)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    fs::rename(&new, &path).unwrap();
    assert!(text(&site).contains("\"b\""), "{}", text(&site));
}

/// The other side of the same stamp: a file rewritten in place, keeping its inode, length and
/// time, is the one change the stamp cannot see, and the view comes from the cache. Run here
/// so that a view that stopped being cached shows.
#[test]
fn a_file_read_again_with_the_same_stamp_comes_from_the_cache() {
    let repo = TempRepo::new("file-cached");
    repo.write("a.rs", "fn a() {}\n");
    let site = repo.site();
    let url = "postil://localhost/api/file?path=a.rs";
    let text = |site: &Site| get_json(site, url)["lines"][0].to_string();
    assert!(text(&site).contains("\"a\""), "{}", text(&site));

    let path = repo.root.join("a.rs");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let file = fs::File::options().write(true).open(&path).unwrap();
    std::io::Write::write_all(&mut &file, b"fn b() {}\n").unwrap();
    file.set_modified(modified).unwrap();
    drop(file);
    assert!(text(&site).contains("\"a\""), "{}", text(&site));
}

#[test]
fn a_file_over_the_read_limit_is_refused_with_its_size_and_one_at_it_is_shown() {
    let repo = TempRepo::new("file-too-large");
    let limit = usize::try_from(crate::repo::MAX_READ).expect("20 MB fits a usize");
    repo.write("at.txt", &"x".repeat(limit));
    repo.write("over.txt", &"x".repeat(limit + 1));

    // Valid text with a two-byte character just past the limit, so the bytes read (the
    // limit plus one) end inside it: refused as large, not as "not text".
    repo.write("wide.txt", &format!("{}é", "x".repeat(limit)));
    let site = repo.site();

    let (status, body) = get(&site, "postil://localhost/api/file?path=wide.txt");
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(body.contains("too large to show"), "{body}");

    let (status, body) = get(&site, "postil://localhost/api/file?path=at.txt");
    assert_eq!(status, StatusCode::OK, "at the limit the file is shown");
    assert!(body.starts_with(r#"{"path":"at.txt""#), "{}", &body[..40]);

    let (status, body) = get(&site, "postil://localhost/api/file?path=over.txt");
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert!(
        body.contains("over.txt is 21 MB, too large to show"),
        "{body}"
    );
}

/// A named pipe would hold the read until something wrote to it, and the page worker with it.
#[test]
fn a_named_pipe_is_refused_without_waiting_for_a_writer() {
    let repo = TempRepo::new("fifo");
    let site = repo.site();
    let made = std::process::Command::new("mkfifo")
        .arg(repo.root.join("pipe"))
        .status()
        .unwrap();
    assert!(made.success());
    std::os::unix::fs::symlink("pipe", repo.root.join("to-pipe")).unwrap();
    for path in ["pipe", "to-pipe"] {
        let (status, body) = get(&site, &format!("postil://localhost/api/file?path={path}"));
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
        assert!(body.contains(path), "{body}");
    }
}

#[test]
fn file_outside_the_repository_is_refused() {
    let repo = TempRepo::new("outside");
    repo.write("a.txt", "a\n");
    let site = repo.site();

    std::os::unix::fs::symlink(".git", repo.root.join("to-git")).unwrap();
    std::os::unix::fs::symlink(".git/config", repo.root.join("to-config")).unwrap();
    std::os::unix::fs::symlink("a.txt", repo.root.join("to-a")).unwrap();

    for path in [
        "..%2Fsecret",
        "src%2F..%2F..%2Fsecret",
        "%2Fetc%2Fpasswd",
        "",
        // git's own files: a remote's address may hold a token.
        ".git%2Fconfig",
        ".GIT%2Fconfig",
        "sub%2F.git%2Fconfig",
        // Nor through a link to them, as a clone may hold.
        "to-git%2Fconfig",
        "to-config",
    ] {
        let (status, body) = get(&site, &format!("postil://localhost/api/file?path={path}"));
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
    }

    // A link to a file of the repository is that file.
    let view = get_json(&site, "postil://localhost/api/file?path=to-a");
    assert_eq!(view["lines"].as_array().unwrap().len(), 1, "{view}");
}

#[test]
fn missing_file_and_missing_parameter_are_errors_with_a_message() {
    let repo = TempRepo::new("missing");
    let site = repo.site();

    let (status, body) = get(&site, "postil://localhost/api/file?path=nope.rs");
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(body.contains("nope.rs"), "{body}");

    // There, but not text to show: a folder, a file that is not UTF-8.
    repo.write("src/a.rs", "fn a() {}\n");
    fs::write(repo.root.join("bytes.bin"), [0xff, 0xfe, 0x00]).unwrap();
    for path in ["src", "bytes.bin"] {
        let (status, body) = get(&site, &format!("postil://localhost/api/file?path={path}"));
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {body}");
    }

    // A path the system cannot take as written.
    let (status, body) = get(&site, "postil://localhost/api/file?path=a%00b");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, _) = get(&site, "postil://localhost/api/file");
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = get(&site, "postil://localhost/nope");
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[test]
fn page_assets_are_served_with_their_types() {
    let repo = TempRepo::new("assets");
    let site = repo.site();
    let cases = [
        ("/", "text/html"),
        ("/app.css", "text/css"),
        ("/styles/dialogs.css", "text/css"),
        ("/styles/runs.css", "text/css"),
        ("/styles/changes.css", "text/css"),
        ("/styles/map.css", "text/css"),
        ("/styles/hub.css", "text/css"),
        ("/styles/work.css", "text/css"),
        ("/styles/plan.css", "text/css"),
        ("/styles/reduced-motion.css", "text/css"),
        ("/icons.svg", "image/svg+xml"),
        ("/agent-logos.svg", "image/svg+xml"),
        ("/fonts/Geist-Variable.woff2", "font/woff2"),
    ];

    for (path, content_type) in cases {
        let uri = format!("postil://localhost{path}");
        let request = Request::builder().uri(uri).body(Vec::new()).unwrap();
        let reply = site.respond(&request);
        assert_eq!(reply.status(), StatusCode::OK, "{path}");
        assert_eq!(reply.headers()[CONTENT_TYPE], content_type, "{path}");
        assert!(!reply.body().is_empty(), "{path}");
    }
}

#[test]
fn page_only_links_to_assets_that_are_served() {
    // Every relative `href="..."` and `src="..."` in `ui/index.html` must be served in `PAGE`.
    let mut linked = 0;
    for attr in ["href=\"", "src=\""] {
        for rest in INDEX_HTML.split(attr).skip(1) {
            let target = rest.split('"').next().unwrap();
            if target.is_empty()
                || target.starts_with('#')
                || target.starts_with("http://")
                || target.starts_with("https://")
                || target.starts_with("data:")
            {
                continue;
            }

            let served_path = format!(
                "/{}",
                target.trim_start_matches("./").trim_start_matches('/')
            );
            assert!(
                PAGE.iter().any(|(served, ..)| *served == served_path),
                "index.html references unserved asset {target:?} ({served_path})"
            );
            linked += 1;
        }
    }

    assert!(
        linked >= 10,
        "expected index.html asset links, found {linked}"
    );

    // Every relative module any non-test page module imports is in PAGE (static `from`, side-effect
    // `import`, and dynamic `import(...)`, with single or double quotes).
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    for entry in fs::read_dir(&ui).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|extension| extension != "js")
            || path
                .file_stem()
                .is_some_and(|stem| stem.to_string_lossy().ends_with(".test"))
        {
            continue;
        }

        let source = fs::read_to_string(&path).unwrap();
        for (prefix, quote) in [
            ("from \"./", '"'),
            ("from './", '\''),
            ("import \"./", '"'),
            ("import './", '\''),
            ("import(\"./", '"'),
            ("import('./", '\''),
        ] {
            for import in source.split(prefix).skip(1) {
                let target = import.split(quote).next().unwrap();
                let name = format!("/{target}");
                assert!(
                    PAGE.iter().any(|(served, ..)| *served == name),
                    "{} imports {name}",
                    path.display()
                );
            }
        }
    }

    for sprite in ["icons.svg", "agent-logos.svg"] {
        assert!(
            UI_ICONS_JS.contains(&format!("\"{sprite}\"")),
            "ui-icons.js loads {sprite}"
        );
    }

    assert!(
        APP_CSS.contains("fonts/Geist-Variable.woff2"),
        "fonts/Geist-Variable.woff2"
    );
}

#[test]
fn query_value_decodes_what_encode_uri_component_writes() {
    // encodeURIComponent("src/my file+é.rs")
    let query = "path=src%2Fmy%20file%2B%C3%A9.rs";
    assert_eq!(query_value(query, "path").unwrap(), "src/my file+é.rs");
    // Percent-encoding allows lowercase hex too, though the page never writes it.
    assert_eq!(query_value("path=%c3%a9%2f", "path").unwrap(), "é/");
}

#[test]
fn query_value_finds_the_key_among_others() {
    assert_eq!(query_value("a=1&path=x&b=2", "path").unwrap(), "x");
    assert_eq!(query_value("pathology=1&path=x", "path").unwrap(), "x");
    assert_eq!(query_value("path=", "path").unwrap(), "");
}

#[test]
fn query_value_rejects_missing_keys_and_bad_escapes() {
    assert_eq!(query_value("", "path"), None);
    assert_eq!(query_value("other=x", "path"), None);
    assert_eq!(query_value("path=%", "path"), None, "escape cut short");
    assert_eq!(query_value("path=%4", "path"), None, "escape cut short");
    assert_eq!(query_value("path=%zz", "path"), None, "not hex");
    assert_eq!(query_value("path=%ff", "path"), None, "not UTF-8");
}

#[test]
fn open_folders_are_kept_per_working_tree_and_read_back() {
    let repo = TempRepo::new("folders");
    repo.write("src/a.rs", "fn a() {}\n");
    let site = repo.site();
    let folders = "postil://localhost/api/folders";
    assert_eq!(get_json(&site, folders), serde_json::json!({ "open": [] }));

    let root = get_json(&site, "postil://localhost/api/repo")["root"].clone();
    let save =
        |open: serde_json::Value| serde_json::json!({ "root": root, "open": open }).to_string();
    let (status, body) = put(
        &site,
        folders,
        &save(serde_json::json!(["src", "src/gone"])),
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        get_json(&repo.site(), folders),
        serde_json::json!({ "open": ["src", "src/gone"] }),
        "a new process reads them"
    );
    assert!(repo.root.join(".git/postil/folders.json").exists());

    // A save of another project's folders, sent as this one opened, is refused.
    let other = r#"{"root": "/elsewhere", "open": ["lib"]}"#;
    let (status, body) = put(&site, folders, other);
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.contains("another project opened"), "{body}");
    assert_eq!(
        get_json(&site, folders),
        serde_json::json!({ "open": ["src", "src/gone"] })
    );

    for bad in [
        save(serde_json::json!("src")),
        r#"{"open": ["src"]}"#.to_owned(),
    ] {
        let (status, body) = put(&site, folders, &bad);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert!(body.contains("unreadable request"), "{body}");
    }

    assert_eq!(post(&site, folders, "").0, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(
        get(&repo.empty_site(), folders).0,
        StatusCode::CONFLICT,
        "no project"
    );
}

#[test]
fn every_page_module_is_served() {
    // The page imports its modules by name; one left out of PAGE stops the page.
    let site = Site::new(None, None, None, no_agents(), quiet());
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui");
    for entry in fs::read_dir(&ui).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let path = Path::new(&name);
        let script = path.extension().is_some_and(|extension| extension == "js");
        let test = path
            .file_stem()
            .is_some_and(|stem| stem.to_string_lossy().ends_with(".test"));
        if !script || test {
            continue;
        }

        let uri = format!("postil://localhost/{name}");
        let reply = site.respond(&Request::builder().uri(uri).body(Vec::new()).unwrap());
        assert_eq!(reply.status(), StatusCode::OK, "{name}");

        // WebKit refuses to run a module served under another type.
        assert_eq!(reply.headers()[CONTENT_TYPE], "text/javascript", "{name}");

        let source = fs::read_to_string(ui.join(&name)).unwrap();
        assert_eq!(reply.body().as_ref(), source.as_bytes(), "{name}");
    }

    // Every stylesheet under `ui/styles/` is served too.
    for entry in fs::read_dir(ui.join("styles")).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if Path::new(&name)
            .extension()
            .is_none_or(|extension| extension != "css")
        {
            continue;
        }

        let uri = format!("postil://localhost/styles/{name}");
        let reply = site.respond(&Request::builder().uri(uri).body(Vec::new()).unwrap());
        assert_eq!(reply.status(), StatusCode::OK, "styles/{name}");
        assert_eq!(reply.headers()[CONTENT_TYPE], "text/css", "styles/{name}");

        let source = fs::read_to_string(ui.join("styles").join(&name)).unwrap();
        assert_eq!(reply.body().as_ref(), source.as_bytes(), "styles/{name}");
    }
}

/// The sha256 of `@dagrejs/dagre` 3.1.3's `dist/dagre.min.js`, the release vendored as
/// `ui/vendor/dagre.min.js` (docs/design.md, "The map's layout").
const DAGRE_SHA256: &str = "54a503e346f93ca0bb10abe7999587e037262935687aca45eb4e4b0f64bbb578";

#[test]
fn every_vendor_file_is_served() {
    // The vendored scripts are loaded by a script element, not imported, so the module tests
    // above do not see them; a missing row would only show when the map first opens.
    let site = Site::new(None, None, None, no_agents(), quiet());
    let vendor = Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/vendor");
    let mut served = Vec::new();
    for entry in fs::read_dir(&vendor).unwrap() {
        let path = entry.unwrap().path();
        if path
            .extension()
            .is_some_and(|extension| extension == "LICENSE")
        {
            continue;
        }

        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        let uri = format!("postil://localhost/vendor/{name}");
        let reply = site.respond(&Request::builder().uri(uri).body(Vec::new()).unwrap());
        assert_eq!(reply.status(), StatusCode::OK, "{name}");
        assert_eq!(reply.headers()[CONTENT_TYPE], "text/javascript", "{name}");
        assert_eq!(reply.body().as_ref(), fs::read(&path).unwrap(), "{name}");
        served.push(name);
    }

    assert_eq!(served, ["dagre.min.js"]);
    assert!(
        include_str!("../../../ui/mermaid.js").contains("\"vendor/dagre.min.js\""),
        "the map and Markdown diagrams load the served path"
    );

    // The bytes are the release vendored, and the license file records their hash, so an
    // edited bundle fails here and not in review.
    let hash = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(vendor.join("dagre.min.js"))
        .output()
        .unwrap();
    let hash = String::from_utf8(hash.stdout).unwrap();
    let hash = hash.split_whitespace().next().unwrap();
    let license = fs::read_to_string(vendor.join("dagre.LICENSE")).unwrap();

    assert_eq!(
        hash, DAGRE_SHA256,
        "ui/vendor/dagre.min.js is not the 3.1.3 release"
    );
    assert!(license.contains(&format!("sha256: {DAGRE_SHA256}")));
}

#[test]
fn a_code_block_is_colored_by_its_language_as_a_file_is() {
    let repo = TempRepo::new("highlight-block");
    let site = repo.site();
    let highlight = |language: &str, text: &str| {
        let body = serde_json::json!({ "language": language, "text": text }).to_string();
        post(&site, "postil://localhost/api/highlight", &body)
    };

    // By the language's name, by an extension of its files, and whatever the case.
    for language in ["rust", "rs", "Rust"] {
        let (status, body) = highlight(language, "fn a() {}");
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            reply["lines"][0][0],
            serde_json::json!(["k", "fn"]),
            "{language}"
        );
    }

    let (status, body) = highlight("rust", "fn a() {}\nlet b = 1;\n");
    assert_eq!(status, StatusCode::OK, "{body}");
    let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        reply["lines"][0],
        serde_json::json!([
            ["k", "fn"],
            ["", " "],
            ["f", "a"],
            ["p", "()"],
            ["", " "],
            ["p", "{}"]
        ]),
    );
    assert_eq!(reply["lines"].as_array().unwrap().len(), 2);

    // A language with no grammar, and what is no language's name: plain lines.
    for language in ["yaml", "x.rs", ""] {
        let (status, body) = highlight(language, "a: 1");
        assert_eq!(status, StatusCode::OK, "{body}");
        let reply: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(reply["lines"], serde_json::json!([[["", "a: 1"]]]));
    }

    let (status, body) = post(&site, "postil://localhost/api/highlight", "{\"text\": 1}");
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
}

#[test]
fn open_in_editor_hands_a_file_of_the_repository_to_the_editor_and_nothing_outside_it() {
    use std::os::unix::fs::PermissionsExt as _;

    let repo = TempRepo::new("open-editor");
    repo.write("src/a.rs", "fn a() {}\n");

    // A fake `code` first on the search path, which logs what it was asked to open. Without
    // it the route falls back to the system's `open`, which would start a real editor.
    let bin = repo.home().join("bin");
    fs::create_dir_all(&bin).unwrap();

    let log = bin.join("opened");
    fs::write(
        bin.join("code"),
        format!("#!/bin/sh\necho \"$*\" >> '{}'\n", log.display()),
    )
    .unwrap();
    fs::set_permissions(bin.join("code"), fs::Permissions::from_mode(0o755)).unwrap();

    let outside = repo.home().join("secret.txt");
    fs::write(&outside, "secret\n").unwrap();
    std::os::unix::fs::symlink(&outside, repo.root.join("link.txt")).unwrap();

    // A link inside the tree that leads into git's own files, as reading one refuses.
    std::os::unix::fs::symlink(".git/config", repo.root.join("config-link")).unwrap();

    let path = bin.into_os_string();
    let site = Site::new(
        Some(&repo.config()),
        Some(&repo.home()),
        None,
        Scanner::new(move || path.clone()),
        quiet(),
    );
    site.open(Repo::open(&repo.root).unwrap(), LiveRun::Stop)
        .unwrap();
    let open = |body: serde_json::Value| {
        post(
            &site,
            "postil://localhost/api/open-editor",
            &body.to_string(),
        )
    };

    for (path, why) in [
        ("", "not a relative path inside the repository"),
        ("../secret.txt", "not a relative path inside the repository"),
        (
            "src/../../secret.txt",
            "not a relative path inside the repository",
        ),
        (
            outside.to_str().unwrap(),
            "not a relative path inside the repository",
        ),
        ("missing.rs", "file not found"),
        ("src", "not a regular file"),
        ("link.txt", "path escapes repository"),
        (".git/config", "not a relative path inside the repository"),
        (
            "sub/.Git/config",
            "not a relative path inside the repository",
        ),
        ("config-link", "not a relative path inside the repository"),
    ] {
        let (status, body) = open(serde_json::json!({ "path": path }));
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert!(body.contains(why), "{path}: {body}");
    }

    assert!(!log.exists(), "no editor was started");

    assert_eq!(
        open(serde_json::json!({ "path": " src/a.rs ", "line": 3 })),
        (StatusCode::OK, "{}".to_owned())
    );
    assert_eq!(
        open(serde_json::json!({ "path": "src/a.rs", "line": 0 })),
        (StatusCode::OK, "{}".to_owned())
    );

    let file = fs::canonicalize(repo.root.join("src/a.rs")).unwrap();
    // Each launcher is its own process: the two may log in either order.
    let mut expected = vec![
        format!("--goto {}:3", file.display()),
        format!("--goto {}", file.display()),
    ];
    expected.sort();

    let opened = || {
        let mut lines: Vec<String> = fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        lines.sort();
        lines
    };

    let mut tries = 0;
    while opened() != expected {
        tries += 1;
        assert!(tries < 600, "{:?}", opened());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn the_file_cache_keeps_the_most_recently_used_within_its_bounds() {
    let temp = crate::testing::TempDir::new("file-cache-bounds");
    let (one, two) = (temp.path().join("one"), temp.path().join("two"));
    std::fs::write(&one, "1").unwrap();
    std::fs::write(&two, "22").unwrap();

    let stamp = FileStamp::at(&one).unwrap();
    let other = FileStamp::at(&two).unwrap();
    let json = |text: &str| -> Arc<[u8]> { Arc::from(text.as_bytes()) };
    let mut cache = FileCache::default();

    cache.insert("a".to_owned(), stamp, json("A"));
    assert_eq!(cache.get("a", stamp).as_deref(), Some(&b"A"[..]));
    assert!(cache.get("a", other).is_none(), "another stamp is a miss");
    assert!(cache.get("b", stamp).is_none(), "another path is a miss");

    // The same path again replaces its entry, counted once.
    cache.insert("a".to_owned(), other, json("AA"));
    assert_eq!(cache.entries.len(), 1);
    assert_eq!(cache.total_bytes, 2);
    assert!(cache.get("a", stamp).is_none(), "the old version is gone");

    // An entry over the per-entry bound is not kept.
    let big: Arc<[u8]> = vec![b'x'; FILE_CACHE_MAX_ENTRY_BYTES + 1].into();
    cache.insert("big".to_owned(), stamp, big);
    assert!(cache.get("big", stamp).is_none());

    // Full: the least recently used goes first, and "a", read just now, stays.
    for n in 1..FILE_CACHE_CAP {
        cache.insert(format!("f{n}"), stamp, json("F"));
    }

    assert!(cache.get("a", other).is_some());
    cache.insert("last".to_owned(), stamp, json("L"));
    assert_eq!(cache.entries.len(), FILE_CACHE_CAP);
    assert!(
        cache.get("f1", stamp).is_none(),
        "the oldest unread is evicted"
    );
    assert!(cache.get("a", other).is_some());
    assert_eq!(cache.total_bytes, 2 + FILE_CACHE_CAP - 1);
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
const IMAGE: &str = "postil://localhost/api/image?path=";

/// The reply to `GET /api/image?path=<path>`, whatever its bytes.
fn image(site: &Site, path: &str) -> super::super::http::Reply {
    let request = Request::builder()
        .uri(format!("{IMAGE}{path}"))
        .body(Vec::new())
        .unwrap();
    site.respond(&request)
}

#[test]
fn an_image_of_the_repository_comes_back_as_its_bytes() {
    let repo = TempRepo::new("image");
    fs::create_dir_all(repo.root.join("docs")).unwrap();
    fs::write(repo.root.join("docs/my pic.PNG"), PNG).unwrap();

    let site = repo.site();

    let reply = image(&site, "docs%2Fmy%20pic.PNG");

    assert_eq!(reply.status(), StatusCode::OK);
    assert_eq!(reply.body().as_ref(), PNG);

    let header = |name: &str| reply.headers()[name].to_str().unwrap().to_owned();
    assert_eq!(header("content-type"), "image/png");
    assert_eq!(header("x-content-type-options"), "nosniff");
    assert_eq!(header("cache-control"), "no-store");
    assert_eq!(
        header("content-security-policy"),
        "default-src 'none'; style-src 'unsafe-inline'; sandbox"
    );

    // Read again each time: the file as it is now.
    fs::write(repo.root.join("docs/my pic.PNG"), [PNG, b"more"].concat()).unwrap();
    assert_eq!(
        image(&site, "docs%2Fmy%20pic.PNG").body().len(),
        PNG.len() + 4
    );

    // Only GET, and only with a path.
    let (status, _) = post(&site, &format!("{IMAGE}docs%2Fmy%20pic.PNG"), "");
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    let (status, _) = get(&site, "postil://localhost/api/image");
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = get(&site, "postil://localhost/api/image?path=");
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[test]
fn each_kind_of_image_is_served_under_its_own_type_and_no_other() {
    let repo = TempRepo::new("image-kinds");
    let kinds: [(&str, &[u8], &str); 8] = [
        ("a.png", PNG, "image/png"),
        ("a.jpg", b"\xff\xd8\xff\xe0\0\x10JFIF", "image/jpeg"),
        ("a.jpeg", b"\xff\xd8\xff\xe1", "image/jpeg"),
        ("a.gif", b"GIF89a\x01\0", "image/gif"),
        ("b.gif", b"GIF87a\x01\0", "image/gif"),
        ("a.webp", b"RIFF\x24\0\0\0WEBPVP8 ", "image/webp"),
        ("a.avif", b"\0\0\0\x1cftypavif\0\0\0\0", "image/avif"),
        ("b.avif", b"\0\0\0\x1cftypavis\0\0\0\0", "image/avif"),
    ];
    for (name, bytes, _) in kinds {
        fs::write(repo.root.join(name), bytes).unwrap();
    }

    // Each under another kind's name, and files that only start like an image.
    fs::write(repo.root.join("jpeg.png"), kinds[1].1).unwrap();
    fs::write(repo.root.join("png.gif"), PNG).unwrap();
    fs::write(repo.root.join("png.webp"), PNG).unwrap();
    fs::write(repo.root.join("gif.avif"), kinds[3].1).unwrap();
    fs::write(repo.root.join("riff.webp"), b"RIFF\x24\0\0\0WAVEfmt ").unwrap();
    fs::write(repo.root.join("mp4.avif"), b"\0\0\0\x1cftypisom\0\0\0\0").unwrap();
    fs::write(repo.root.join("short.webp"), b"RIFF").unwrap();
    fs::write(repo.root.join("short.avif"), b"\0\0\0\x1cftyp").unwrap();
    fs::write(repo.root.join("empty.png"), b"").unwrap();

    let site = repo.site();

    for (name, bytes, kind) in kinds {
        let reply = image(&site, name);
        assert_eq!(reply.status(), StatusCode::OK, "{name}");
        assert_eq!(reply.headers()[CONTENT_TYPE], kind, "{name}");
        assert_eq!(reply.body().as_ref(), bytes, "{name}");
    }

    for name in [
        "jpeg.png",
        "png.gif",
        "png.webp",
        "gif.avif",
        "riff.webp",
        "mp4.avif",
        "short.webp",
        "short.avif",
        "empty.png",
    ] {
        let reply = image(&site, name);
        assert_eq!(reply.status(), StatusCode::UNPROCESSABLE_ENTITY, "{name}");
        assert_eq!(reply.headers()[CONTENT_TYPE], "text/plain", "{name}");
    }
}

#[test]
fn an_svg_is_served_only_when_its_first_element_is_svg() {
    let repo = TempRepo::new("image-svg");
    let drawn = [
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
        "<svg>\n</svg>",
        "<svg/>",
        "\u{feff}  <?xml version=\"1.0\"?>\n<!-- a comment -->\n<!DOCTYPE svg PUBLIC \"-//W3C//DTD \
         SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\">\n<svg\twidth=\"1\"/>",
        "<!doctype svg><svg></svg>",
    ];

    let refused: [&[u8]; 9] = [
        b"<html><svg></svg></html>",
        b"<svgx></svgx>",
        b"<svg",
        b"text with <svg> in it",
        b"<?xml version=\"1.0\"<svg/>",
        b"<!-- never closed <svg/>",
        b"<!DOCTYPE svg <svg/",
        b"<!DOCTYPE svg [<!ENTITY a \"b\">]><svg/>",
        b"<svg>\xff</svg>",
    ];

    for (index, text) in drawn.iter().enumerate() {
        fs::write(repo.root.join(format!("drawn{index}.svg")), text).unwrap();
    }

    for (index, bytes) in refused.iter().enumerate() {
        fs::write(repo.root.join(format!("refused{index}.svg")), bytes).unwrap();
    }

    fs::write(repo.root.join("drawn.png"), drawn[0]).unwrap();

    let site = repo.site();

    for (index, text) in drawn.iter().enumerate() {
        let reply = image(&site, &format!("drawn{index}.svg"));
        assert_eq!(reply.status(), StatusCode::OK, "{text}");
        assert_eq!(reply.headers()[CONTENT_TYPE], "image/svg+xml");
        assert!(reply.headers().contains_key("content-security-policy"));
    }

    for (index, bytes) in refused.iter().enumerate() {
        let reply = image(&site, &format!("refused{index}.svg"));
        assert_eq!(
            reply.status(),
            StatusCode::UNPROCESSABLE_ENTITY,
            "{:?}",
            String::from_utf8_lossy(bytes)
        );
    }

    assert_eq!(
        image(&site, "drawn.png").status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
}

#[test]
fn a_file_that_is_no_image_of_the_repository_is_refused() {
    let repo = TempRepo::new("image-refused");

    // A folder no other test names: `TempRepo::new("outside")` is `postil-<pid>-outside`,
    // and a test removing it while this one runs turned the links below into dangling ones.
    let outside_dir = crate::testing::TempDir::new("image-refused-outside");
    let outside = outside_dir.path();
    fs::write(outside.join("secret.png"), PNG).unwrap();
    fs::write(repo.root.join("real.png"), PNG).unwrap();
    fs::write(repo.root.join("text.png"), "not an image\n").unwrap();
    fs::write(repo.root.join("real.txt"), PNG).unwrap();
    fs::write(repo.root.join("noextension"), PNG).unwrap();
    fs::write(repo.root.join(".git/in-git.png"), PNG).unwrap();
    fs::create_dir_all(repo.root.join("folder.png")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.png"), repo.root.join("out.png")).unwrap();
    std::os::unix::fs::symlink(outside, repo.root.join("out")).unwrap();
    std::os::unix::fs::symlink(outside.join("gone.png"), repo.root.join("out-gone.png")).unwrap();
    std::os::unix::fs::symlink("real.png", repo.root.join("in.png")).unwrap();
    std::os::unix::fs::symlink(".git/in-git.png", repo.root.join("git.png")).unwrap();
    std::os::unix::fs::symlink("gone.png", repo.root.join("dangling.png")).unwrap();

    let status = Command::new("mkfifo")
        .arg(repo.root.join("pipe.png"))
        .status()
        .unwrap();
    assert!(status.success());

    let site = repo.site();

    let status = |path: &str| image(&site, path).status();
    assert_eq!(status("real.png"), StatusCode::OK);

    // A link that stays in the repository is followed.
    assert_eq!(status("in.png"), StatusCode::OK);

    // Out of the repository: by the path as written, and through a link to a file or folder.
    assert_eq!(status("..%2Fsecret.png"), StatusCode::BAD_REQUEST);
    assert_eq!(status("docs%2F..%2Freal.png"), StatusCode::BAD_REQUEST);

    let absolute = outside.join("secret.png");
    assert_eq!(
        status(&absolute.to_string_lossy().replace('/', "%2F")),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(status("out.png"), StatusCode::BAD_REQUEST);
    assert_eq!(status("out%2Fsecret.png"), StatusCode::BAD_REQUEST);

    // Git's own files, named or linked to.
    assert_eq!(status(".git%2Fin-git.png"), StatusCode::BAD_REQUEST);
    assert_eq!(status("git.png"), StatusCode::BAD_REQUEST);

    // No image by its name, or by its bytes.
    assert_eq!(status("real.txt"), StatusCode::BAD_REQUEST);
    assert_eq!(status("noextension"), StatusCode::BAD_REQUEST);
    assert_eq!(status("text.png"), StatusCode::UNPROCESSABLE_ENTITY);

    // Not a file: a folder, a pipe (which is never opened), nothing at all.
    assert_eq!(status("folder.png"), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(status("pipe.png"), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(status("missing.png"), StatusCode::NOT_FOUND);
    assert_eq!(status("dangling.png"), StatusCode::NOT_FOUND);

    // A link out of the repository to nothing is missing, as one inside is: what is not
    // there cannot be followed to see where it is.
    assert_eq!(status("out-gone.png"), StatusCode::NOT_FOUND);

    // Nothing of a refused file is in the reply.
    let reply = image(&site, "out.png");
    assert_eq!(reply.headers()[CONTENT_TYPE], "text/plain");
    assert!(!reply.body().starts_with(b"\x89PNG"));

    // Opened by a path through a link, the repository refuses and serves the same files:
    // its root and each file are compared with every link in both followed.
    let linked = outside.join("linked-repo");
    std::os::unix::fs::symlink(&repo.root, &linked).unwrap();

    let through = repo.empty_site();
    through
        .open(Repo::open(&linked).unwrap(), LiveRun::Stop)
        .unwrap();
    for (path, expected) in [
        ("real.png", StatusCode::OK),
        ("in.png", StatusCode::OK),
        ("out.png", StatusCode::BAD_REQUEST),
        ("out%2Fsecret.png", StatusCode::BAD_REQUEST),
        ("git.png", StatusCode::BAD_REQUEST),
    ] {
        assert_eq!(image(&through, path).status(), expected, "{path}");
    }

    // Whatever the answer, a file out of the repository is never what comes back.
    for site in [&site, &through] {
        for path in [
            "out.png",
            "out%2Fsecret.png",
            "out-gone.png",
            "..%2Fsecret.png",
        ] {
            let reply = image(site, path);
            assert_ne!(reply.status(), StatusCode::OK, "{path}");
            assert_ne!(reply.body().as_ref(), PNG, "{path}");
        }
    }
}

#[test]
fn an_image_over_the_limit_is_refused_and_one_at_it_is_served() {
    let repo = TempRepo::new("image-large");
    let limit = usize::try_from(crate::site::image_routes::MAX_IMAGE).unwrap();
    let mut bytes = PNG.to_vec();
    bytes.resize(limit, 0);
    fs::write(repo.root.join("at.png"), &bytes).unwrap();
    bytes.push(0);
    fs::write(repo.root.join("over.png"), &bytes).unwrap();

    let site = repo.site();

    let at = image(&site, "at.png");
    assert_eq!(at.status(), StatusCode::OK);
    assert_eq!(at.body().len(), limit);

    let over = image(&site, "over.png");
    assert_eq!(over.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(over.body().len() < 1000);

    // Refused by its size before any of it is read.
    let told = String::from_utf8_lossy(over.body());
    assert!(
        told.contains("larger than the largest image shown"),
        "{told}"
    );
}

#[test]
fn a_source_is_read_whole_only_up_to_the_limit() {
    use crate::site::image_routes::read_within;

    assert_eq!(read_within(&b"abc"[..], 3).unwrap(), Some(b"abc".to_vec()));
    assert_eq!(read_within(&b""[..], 3).unwrap(), Some(Vec::new()));

    // One byte more, as a file that grew after its size was asked: refused, not cut short.
    assert_eq!(read_within(&b"abcd"[..], 3).unwrap(), None);
    assert_eq!(read_within(&b"abcdefgh"[..], 3).unwrap(), None);
}

#[test]
fn an_image_is_refused_with_no_project_open() {
    let repo = TempRepo::new("image-no-project");
    fs::write(repo.root.join("a.png"), PNG).unwrap();

    let site = repo.empty_site();
    let (status, _) = get(&site, "postil://localhost/api/image?path=a.png");
    assert_eq!(status, StatusCode::CONFLICT);
}
