//! The real window: the `postil` binary opened on a repository with `--bench`, which builds the
//! window, the webview, the menu bar and the event loop, shows a file, scrolls through it, and
//! quits by itself. It covers what no unit test can reach: AppKit makes windows and menus on
//! the main thread of a logged-in session only, and the test harness runs tests on threads of
//! its own.
//!
//! It opens a window on the screen for a few seconds, so it is ignored unless asked for, in a
//! logged-in macOS session (a terminal, or a CI runner with a desktop):
//! `cargo test --test window -- --ignored`.

use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long the bench may take, the window's opening included: past the app's own limit (two
/// minutes), so the app ends a bench that stalls and says why before this kills it.
const LIMIT: Duration = Duration::from_secs(150);

/// An empty directory in the temporary directory, made afresh. `name` must differ between
/// tests.
fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("postil-window-{name}-{}", std::process::id()));
    drop(fs::remove_dir_all(&dir));
    fs::create_dir_all(&dir).unwrap();

    dir
}

struct DirGuard(PathBuf);
impl Drop for DirGuard {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.0));
    }
}

#[test]
#[ignore = "opens the app's window: needs a logged-in macOS session, see the README, Development"]
fn the_window_opens_on_a_repository_shows_a_file_and_closes_by_itself() {
    let repo = temp_dir("repo");
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    git(&["init", "--quiet"]);

    let lines = (1..=400).fold(String::new(), |mut text, n| {
        text.push_str(&format!("fn f{n}() {{}}\n"));
        text
    });
    fs::write(repo.join("long.rs"), lines).unwrap();

    let config = temp_dir("config");
    let _repo_guard = DirGuard(repo.clone());
    let _config_guard = DirGuard(config.clone());

    let mut child = Command::new(env!("CARGO_BIN_EXE_postil"))
        .arg(&repo)
        .args(["--bench", "long.rs"])
        // The recent list and the settings go here, not into the engineer's own.
        .env("XDG_CONFIG_HOME", &config)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    // Both streams are read as the app runs: one that filled its pipe would block the app on
    // its next write, and the bench would never finish.
    let read = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                drop(pipe.read_to_string(&mut text));
            }
            text
        })
    };
    let stdout = read(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = read(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );

    // A bench that never finishes (a window that never paints, as one that opens hidden
    // behind others may) fails the test rather than hanging the suite.
    let deadline = Instant::now() + LIMIT;
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            drop(child.kill());
            drop(child.wait());
            panic!(
                "the bench did not finish within {LIMIT:?}\n{}\n{}",
                stdout.join().unwrap(),
                stderr.join().unwrap()
            );
        }

        std::thread::sleep(Duration::from_millis(100));
    }

    let status = child.wait().unwrap();
    let stdout = stdout.join().unwrap();
    let stderr = stderr.join().unwrap();
    // A debug build may miss the map's layout budget, which the bench reports and fails on;
    // the window opening, painting and closing is what this test is about.
    let missed_budget = stderr.contains("postil: bench: ") && stderr.contains("over its");
    assert!(
        status.success() || missed_budget,
        "{status}\n{stdout}\n{stderr}"
    );
    assert!(stdout.contains("launch_to_paint_ms "), "{stdout}");
    let page = stdout
        .lines()
        .find_map(|line| line.strip_prefix("page "))
        .unwrap_or_else(|| panic!("no page report: {stdout}"));
    let report: serde_json::Value = serde_json::from_str(page).unwrap();
    assert!(report.is_object(), "{report}");
    assert!(report["diagram"]["layoutMs"].is_number(), "{report}");
}
