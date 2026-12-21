//! The `postil` binary's failures that happen before any window opens.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A temporary directory removed on drop (restoring owner permissions first if locked).
struct TempDir {
    path: PathBuf,
    restore_mode: bool,
}

impl TempDir {
    fn new(name: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("postil-cli-{}-{n}-{name}", std::process::id()));
        drop(std::fs::remove_dir_all(&path));
        std::fs::create_dir_all(&path).expect("the temporary directory is writable");

        Self {
            path,
            restore_mode: false,
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if self.restore_mode {
            use std::os::unix::fs::PermissionsExt;
            drop(std::fs::set_permissions(
                &self.path,
                std::fs::Permissions::from_mode(0o755),
            ));
        }

        drop(std::fs::remove_dir_all(&self.path));
    }
}

/// The `postil` binary, with its configuration (the recent list) in a per-call temporary
/// directory: a test must not write the engineer's own `~/.config/postil` or leak temp dirs.
fn command() -> (Command, TempDir) {
    let config = TempDir::new("config");
    let mut command = Command::new(env!("CARGO_BIN_EXE_postil"));
    command
        .env("XDG_CONFIG_HOME", config.path())
        // The assertions quote git's messages, which are translated under other locales.
        .env("LC_ALL", "C");

    (command, config)
}

fn postil(args: &[&str]) -> Output {
    let (mut cmd, _config) = command();
    cmd.args(args)
        .output()
        .expect("the test binary was built by cargo")
}

/// A new git repository in the temporary directory. `name` must differ between tests.
fn temp_repo(name: &str) -> TempDir {
    let dir = TempDir::new(name);
    let init = Command::new("git")
        .arg("-C")
        .arg(dir.path())
        .args(["init", "--quiet"])
        .status()
        .expect("git runs");
    assert!(init.success());

    dir
}

/// An empty directory in the temporary directory. `name` must differ between tests.
fn temp_dir(name: &str) -> TempDir {
    TempDir::new(name)
}

#[test]
fn missing_git_is_named_with_the_fix_and_exits_1() {
    let (mut cmd, _config) = command();
    let output = cmd
        .arg(std::env::temp_dir())
        .env("PATH", "")
        .output()
        .expect("the test binary was built by cargo");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("cannot run git (is it installed and on PATH?)"),
        "{stderr}"
    );
}

#[test]
fn bad_arguments_print_usage_and_exit_2() {
    let output = postil(&["--bench"]);

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("--bench needs a file"), "{stderr}");
    assert!(stderr.contains("usage: postil"), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
}

/// `prefix` followed by the byte 0xFF, which is never UTF-8.
fn not_utf8(prefix: &str) -> OsString {
    let mut bytes = prefix.as_bytes().to_vec();
    bytes.push(0xFF);
    OsString::from_vec(bytes)
}

#[test]
fn a_folder_that_is_not_utf8_is_looked_for_like_any_other() {
    let (mut cmd, _config) = command();
    let output = cmd
        .arg(not_utf8("/no/such/"))
        .output()
        .expect("the test binary was built by cargo");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(stderr, "postil: /no/such/\u{FFFD} is not a folder\n");
}

#[test]
fn a_bench_file_that_is_not_utf8_prints_usage_and_exits_2() {
    let (mut cmd, _config) = command();
    let output = cmd
        .args([OsString::from("--bench"), not_utf8("a")])
        .output()
        .expect("the test binary was built by cargo");

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.starts_with("postil: --bench needs a UTF-8 file name, not a\u{FFFD}\nusage:"),
        "{stderr}"
    );
}

#[test]
fn directory_outside_a_repository_is_named_and_exits_1() {
    let dir = temp_dir("not-a-repo");

    let output = postil(&[dir.path().to_str().unwrap()]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    let expected = format!(
        "postil: {} is not in a git repository\n",
        dir.path().display()
    );
    assert_eq!(stderr, expected);
}

#[test]
fn a_path_that_is_not_a_folder_is_named_and_exits_1() {
    let output = postil(&["/no/such/folder"]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(stderr, "postil: /no/such/folder is not a folder\n");
}

#[test]
fn bench_of_a_missing_file_fails_instead_of_timing_an_empty_pane() {
    let dir = temp_repo("bench-missing");

    let output = postil(&[dir.path().to_str().unwrap(), "--bench", "typo.rs"]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("typo.rs"), "{stderr}");
    assert!(
        output.stdout.is_empty(),
        "no report for a file that was never shown"
    );
}

// The next tests run a benchmark of a missing file: it fails right after the project opens
// and before any window, so reaching its "typo.rs" error shows the project opened.

#[test]
fn a_plain_folder_is_recognised_whatever_the_language_of_git() {
    let dir = temp_dir("german");

    // German, when git here speaks it: the app must not depend on git's language. A git built
    // without translations, or a machine without the locale, prints English anyway, and this
    // test then proves nothing, so on a laptop it says so and stops. On CI it fails instead:
    // a skip there would leave the property unchecked everywhere.
    let probe = Command::new("git")
        .arg("-C")
        .arg(dir.path())
        .arg("rev-parse")
        .env("LC_ALL", "de_DE.UTF-8")
        .output()
        .expect("git runs");
    if String::from_utf8_lossy(&probe.stderr).contains("not a git repository") {
        assert!(
            std::env::var_os("CI").is_none(),
            "CI's git must translate to German for this test; install one that does"
        );
        eprintln!("skipped: git here does not translate its messages to German");

        return;
    }

    let (mut cmd, _config) = command();
    let output = cmd
        .env("LC_ALL", "de_DE.UTF-8")
        .arg(dir.path())
        .output()
        .expect("the test binary was built by cargo");

    let stderr = String::from_utf8(output.stderr).unwrap();
    let expected = format!(
        "postil: {} is not in a git repository\n",
        dir.path().display()
    );
    assert_eq!(stderr, expected);
}

#[test]
fn without_a_home_directory_a_project_still_opens() {
    let dir = temp_repo("no-home");

    let (mut cmd, _config) = command();
    let output = cmd
        .env_remove("HOME")
        .env_remove("XDG_CONFIG_HOME")
        .args([dir.path().to_str().unwrap(), "--bench", "typo.rs"])
        .output()
        .expect("the test binary was built by cargo");

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("typo.rs"), "{stderr}");
}

#[test]
fn the_home_folder_is_never_offered_to_become_a_repository() {
    let home = temp_dir("home");

    let (mut cmd, _config) = command();
    let output = cmd
        .env("HOME", home.path())
        .arg(home.path())
        .output()
        .expect("the test binary was built by cargo");

    let stderr = String::from_utf8(output.stderr).unwrap();
    let expected = format!(
        "postil: {} is not in a git repository (open a project folder inside it)\n",
        home.path().display()
    );
    assert_eq!(stderr, expected);
}

#[test]
fn a_git_dir_left_in_the_environment_does_not_redirect_git() {
    let dir = temp_repo("git-dir");

    let (mut cmd, _config) = command();
    let output = cmd
        .env("GIT_DIR", "/no/such/git/dir")
        .args([dir.path().to_str().unwrap(), "--bench", "typo.rs"])
        .output()
        .expect("the test binary was built by cargo");

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("typo.rs"), "{stderr}");
}

#[test]
fn a_file_given_as_the_folder_is_named_and_exits_1() {
    let dir = temp_dir("file-not-folder");
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "").expect("the temporary directory is writable");

    let output = postil(&[file.to_str().unwrap()]);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(
        stderr,
        format!("postil: {} is not a folder\n", file.display())
    );
}

#[test]
fn a_folder_that_cannot_be_looked_at_keeps_git_s_explanation() {
    use std::os::unix::fs::PermissionsExt;

    // Root enters any folder, whatever its mode.
    let id = Command::new("id").arg("-u").output().expect("id runs");
    if String::from_utf8_lossy(&id.stdout).trim() == "0" {
        eprintln!("skipped: running as root, which file modes do not stop");

        return;
    }

    // A folder inside a parent nobody may enter: it exists, so it is not "not a folder".
    let mut parent = temp_dir("locked");
    let inside = parent.path().join("project");
    std::fs::create_dir_all(&inside).expect("the temporary directory is writable");
    parent.restore_mode = true;
    std::fs::set_permissions(parent.path(), std::fs::Permissions::from_mode(0o000))
        .expect("the test owns the folder");

    let output = postil(&[inside.to_str().unwrap()]);
    drop(parent);

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("postil: git rev-parse"), "{stderr}");
    assert!(!stderr.contains("is not a folder"), "{stderr}");
}

#[test]
fn a_bare_binary_refuses_dictation_and_does_not_exit() {
    // This integration test runs as a bare executable with no .app bundle or Info.plist.
    // Calling macOS Speech/AVAudio APIs directly would cause TCC to abort the process;
    // preflight_bundle must refuse cleanly with a message instead.
    let error = postil::preflight_bundle().expect_err("a bare binary has no Info.plist");
    #[cfg(all(target_os = "macos", feature = "dictation"))]
    assert!(
        error.contains("Postil.app") || error.contains("Info.plist") || error.contains("macOS"),
        "{error}"
    );
    #[cfg(not(all(target_os = "macos", feature = "dictation")))]
    assert!(error.contains("unavailable"), "{error}");
}
